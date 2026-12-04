//! 屏幕空间反射的帧编排：按设置决定录不录 ④.7 段，并打包 48 B push。
//!
//! 三个条件任一不满足就返回 `None`（整段跳过，零命令零屏障）：
//! - 设置里没开；
//! - 当前是 Lambert 以外的调试视图（`mode 10` 等视图逐字节不变，反射不叠在调试图上）；
//! - 尺寸为 0（最小化）。
//!
//! 参数面（[`ReflectionSettings`]）走 push constants，不进共享帧 UBO——SSR 是独立段，
//! 参数变化不该动 `FRAME_UBO_SIZE` 那套三处同步的契约。

use ash::vk;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::render::{
    DescSet, ReflectionCompositePipeline, ReflectionCopyPipeline, ReflectionFrameDraw,
    ReflectionSettings, ReflectionTargets, RenderMode, SsrFrameDraw, SsrPipelines,
};

/// 步进 push 的字节数（与 `shaders/scene/reflection/ssr.wgsl` 的 `PushSsr` 同形）。
const PUSH_BYTES: usize = 128;

/// 反射取用束：设置 + 三条管线（都恒插入，开关只决定录不录）。
#[derive(SystemParam)]
pub(in crate::driver) struct ReflectionInput<'w> {
    pub(in crate::driver) settings: Res<'w, ReflectionSettings>,
    pub(in crate::driver) copy: Res<'w, ReflectionCopyPipeline>,
    pub(in crate::driver) pipelines: Res<'w, SsrPipelines>,
    pub(in crate::driver) composite: Res<'w, ReflectionCompositePipeline>,
}

/// 组装本帧反射录制束；关档 / 调试视图 / 尺寸为零返回 `None`。
#[allow(clippy::too_many_arguments)]
pub(in crate::driver) fn prepare_reflection(
    targets: &mut ReflectionTargets,
    view_proj: bevy::math::Mat4,
    camera: Option<(bevy::math::Vec3, bevy::math::Quat)>,
    input: &ReflectionInput,
    mode: RenderMode,
    slot: usize,
    extent: vk::Extent2D,
    hdr_image: vk::Image,
    hdr_view: vk::ImageView,
    frame_set: DescSet,
    gbuffer_set: DescSet,
    ibl_set: DescSet,
) -> Option<ReflectionFrameDraw> {
    if !input.settings.enabled {
        return None;
    }
    // 调试视图（mode 1–12）不叠反射：这些 view 逐字节等于关反射时的读数
    if mode != RenderMode::Lambert {
        return None;
    }
    let half = targets.half_extent();
    if extent.width == 0 || extent.height == 0 || half.width == 0 || half.height == 0 {
        return None;
    }
    let copy = targets.copy_target(slot);
    let (parity, prev_view_proj, frame_no) = targets.history_frame(slot);
    // 抖动相位按「帧对」推进：两个在飞帧槽共用同一个相位，避免屏幕在两张
    // 采样不同的图之间来回切换（表现为整幅画面高频抖动）；相位每两帧换一次，
    // 时域累积仍能把相邻相位平均掉。
    let jitter_index = frame_no / 2 + 1;
    let jitter = [halton(jitter_index, 2) - 0.5, halton(jitter_index, 3) - 0.5];
    // 相机运动自适应：转动视角时整幅反射内容都换掉，0.98 的历史权重会让画面
    // 拖影好几秒（实测 40° 转动后要 ~8 s 才收敛）。按每帧运动量把历史权重指数
    // 压下去——静止时满权重（抖动照常被平均掉），运动时近乎直取本帧。
    let motion_deg = match (camera, targets.prev_pose(slot)) {
        (Some((pos, rot)), Some((prev_pos, prev_rot))) => {
            rot.angle_between(prev_rot).to_degrees() + pos.distance(prev_pos) * 20.0
        }
        _ => f32::INFINITY,
    };
    // 相机控制器每帧按轨道重写变换，浮点噪声会让静止画面也测出 ~0.04°/帧；
    // 低于 0.1°/帧一律视为静止，否则权重被噪声压低、时域平均不够、画面发毛。
    let motion_eff = (motion_deg - 0.1).max(0.0);
    // `f32::exp` 被 clippy.toml 的 disallowed-methods 拦下（libm 确定性），统一走 bevy_math::ops。
    let motion_scale = bevy::math::ops::exp(-(motion_eff / 0.4));
    let march = SsrFrameDraw::new(
        &input.pipelines,
        frame_set,
        gbuffer_set,
        targets.march_set(slot),
        targets.resolve_set(slot, parity),
        half,
        reflection_push(
            extent,
            half,
            &input.settings,
            prev_view_proj,
            jitter,
            motion_scale,
        ),
        targets.history_images(slot, parity),
        targets.march_images(slot),
    );
    let draw = ReflectionFrameDraw::new(
        march,
        hdr_image,
        hdr_view,
        copy.image(),
        copy.view(),
        extent,
        input.copy.rec(),
        input.composite.rec(),
        gbuffer_set,
        [
            frame_set,
            gbuffer_set,
            ibl_set,
            targets.sample_set(slot, parity),
        ],
    );
    // 本帧录完才推进时域状态：历史读源是「上一帧写的」，写目标是另一张。
    targets.advance_history(slot, view_proj);
    targets.set_prev_pose(slot, camera);
    Some(draw)
}

/// 打包 `PushSsr`：4×u32 尺寸、u32 步数、u32 填充、5×f32 参数、u32 填充 = 48 B。
fn reflection_push(
    full: vk::Extent2D,
    half: vk::Extent2D,
    settings: &ReflectionSettings,
    prev_view_proj: bevy::math::Mat4,
    jitter: [f32; 2],
    motion_scale: f32,
) -> [u8; PUSH_BYTES] {
    let mut out = [0u8; PUSH_BYTES];
    let words: [u32; 6] = [
        full.width,
        full.height,
        half.width,
        half.height,
        settings.steps.max(1),
        0,
    ];
    for (i, w) in words.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_ne_bytes());
    }
    let floats: [f32; 5] = [
        settings.max_distance_m.max(0.05),
        settings.thickness_m.max(0.0),
        settings.roughness_cutoff.clamp(0.0, 1.0),
        settings.edge_fade.clamp(0.0, 1.0),
        settings.intensity.max(0.0),
    ];
    for (i, f) in floats.iter().enumerate() {
        out[24 + i * 4..28 + i * 4].copy_from_slice(&f.to_ne_bytes());
    }
    // 48..112：上一帧 view_proj（列主序，与 Mat4::to_cols_array 一致）。
    for (i, v) in prev_view_proj.to_cols_array().iter().enumerate() {
        out[48 + i * 4..52 + i * 4].copy_from_slice(&v.to_ne_bytes());
    }
    // 112..120：本帧抖动（半分辨率像素单位，中心采样为 0）。
    for (i, v) in jitter.iter().enumerate() {
        out[112 + i * 4..116 + i * 4].copy_from_slice(&v.to_ne_bytes());
    }
    // 120..124：历史权重；0 = 时域关闭（shader 直取本帧）。
    let weight = if settings.temporal {
        (settings.temporal_weight.clamp(0.0, 0.995) * motion_scale.clamp(0.0, 1.0)).min(0.995)
    } else {
        0.0
    };
    out[120..124].copy_from_slice(&weight.to_ne_bytes());
    out
}

/// Halton 低差异序列（base 2/3）：抖动在 [0,1)，减去 0.5 得到像素内偏移。
fn halton(index: u32, base: u32) -> f32 {
    let mut f = 1.0f32;
    let mut r = 0.0f32;
    let mut i = index;
    while i > 0 {
        f /= base as f32;
        r += f * (i % base) as f32;
        i /= base;
    }
    r
}
