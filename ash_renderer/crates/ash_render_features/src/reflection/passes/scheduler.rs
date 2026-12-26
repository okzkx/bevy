//! 屏幕空间反射帧备料调度：按设置/模式/尺寸门控，打包 128 B push 与相机运动衰减，
//! 产出录制束 + 待提交时域更新票据（历史翻转延后至 `on_submitted` 发布）。

use ash::vk;
use bevy::math::{Mat4, Quat, Vec3};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::resident::render_mode::RenderMode;
use ash_render_core::stats::prepared::Prepared;

use super::super::config::ReflectionSettings;
use super::super::resources::{ReflectionPipelines, ReflectionTargets, SSR_PUSH_BYTES};
use super::frame_draw::ReflectionFrameDraw;
use super::ssr_draw::SsrFrameDraw;

/// `ReflectionGpu::prepare` 的结构化帧入参（消除多参签名）。
pub struct ReflectionPrepareInput<'a> {
    pub settings: &'a ReflectionSettings,
    pub view_proj: Mat4,
    pub camera: Option<(Vec3, Quat)>,
    pub mode: RenderMode,
    pub slot: usize,
    pub extent: vk::Extent2D,
    pub hdr_image: vk::Image,
    pub hdr_view: vk::ImageView,
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub ibl_set: DescSet,
    pub scgi_set: DescSet,
    pub ssao_set: DescSet,
}

/// 仅当本帧录制成功提交后才落账的时域历史更新载荷。
#[derive(Clone, Copy, Debug)]
pub struct ReflectionSubmitted {
    pub(crate) view_proj: Mat4,
    pub(crate) camera: Option<(Vec3, Quat)>,
}

/// `ReflectionGpu::prepare` 的产物：自报追踪的录制束 + 待提交历史载荷。
pub struct ReflectionPrepared {
    pub prepared: Prepared<ReflectionFrameDraw>,
    pub submitted: Option<ReflectionSubmitted>,
}

/// 纯调度与 128 B push 打包（不提前推进 `HistoryLedger`，由 `on_submitted` 落账）。
pub(crate) fn prepare_reflection_draw(
    targets: &ReflectionTargets,
    pipelines: &ReflectionPipelines,
    input: ReflectionPrepareInput<'_>,
) -> ReflectionPrepared {
    if !input.settings.enabled {
        return ReflectionPrepared {
            prepared: Prepared::disabled("ReflectionSettings.enabled=false"),
            submitted: None,
        };
    }
    if input.mode != RenderMode::Lambert {
        return ReflectionPrepared {
            prepared: Prepared::skipped("仅 Lambert 模式录制"),
            submitted: None,
        };
    }
    let half = targets.half_extent();
    if input.extent.width == 0
        || input.extent.height == 0
        || half.width == 0
        || half.height == 0
    {
        return ReflectionPrepared {
            prepared: Prepared::skipped("目标未就绪或尺寸为零"),
            submitted: None,
        };
    }

    let copy = targets.copy_target(input.slot);
    let ledger = targets.ledger();
    let (parity, prev_view_proj, frame_no) = ledger.frame_state(input.slot);
    // 抖动相位按「帧对」推进，避免双缓冲帧槽来回抖动
    let jitter_index = frame_no / 2 + 1;
    let jitter = [halton(jitter_index, 2) - 0.5, halton(jitter_index, 3) - 0.5];
    let motion_scale = compute_motion_scale(input.camera, ledger.prev_pose(input.slot));

    let push = reflection_push(
        input.extent,
        half,
        input.settings,
        prev_view_proj,
        jitter,
        motion_scale,
    );
    let march = SsrFrameDraw {
        march: pipelines.march(),
        resolve: pipelines.resolve(),
        frame_set: input.frame_set,
        gbuffer_set: input.gbuffer_set,
        march_set: targets.march_set(input.slot),
        resolve_set: targets.resolve_set(input.slot, parity),
        half,
        push,
        history: targets.history_images(input.slot, parity),
        work: targets.march_images(input.slot),
    };
    let draw = ReflectionFrameDraw {
        march,
        hdr_image: input.hdr_image,
        hdr_view: input.hdr_view,
        copy_image: copy.image(),
        copy_view: copy.view(),
        extent: input.extent,
        copy_pipeline: pipelines.copy_rec(),
        composite_pipeline: pipelines.composite_rec(),
        copy_set: input.gbuffer_set,
        composite_sets: [
            input.frame_set,
            input.gbuffer_set,
            input.ibl_set,
            targets.sample_set(input.slot, parity),
            input.scgi_set,
            input.ssao_set,
        ],
        roughness_cutoff: input.settings.roughness_cutoff.clamp(0.0, 1.0),
    };
    ReflectionPrepared {
        prepared: Prepared::recorded(draw),
        submitted: Some(ReflectionSubmitted {
            view_proj: input.view_proj,
            camera: input.camera,
        }),
    }
}

/// 相机运动自适应衰减系数：静止（< 0.1°/帧）满权重 1.0，转动/平移时指数压低历史权重防拖影。
fn compute_motion_scale(camera: Option<(Vec3, Quat)>, prev: Option<(Vec3, Quat)>) -> f32 {
    let motion_deg = match (camera, prev) {
        (Some((pos, rot)), Some((prev_pos, prev_rot))) => {
            rot.angle_between(prev_rot).to_degrees() + pos.distance(prev_pos) * 20.0
        }
        _ => f32::INFINITY,
    };
    let motion_eff = (motion_deg - 0.1).max(0.0);
    bevy::math::ops::exp(-(motion_eff / 0.4))
}

/// 打包 128 B `PushSsr`（4×u32 尺寸 + 步数 + pad + 5×f32 参数 + pad + prev_view_proj + jitter + weight + pad）。
fn reflection_push(
    full: vk::Extent2D,
    half: vk::Extent2D,
    settings: &ReflectionSettings,
    prev_view_proj: Mat4,
    jitter: [f32; 2],
    motion_scale: f32,
) -> [u8; SSR_PUSH_BYTES] {
    let mut out = [0u8; SSR_PUSH_BYTES];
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
    for (i, v) in prev_view_proj.to_cols_array().iter().enumerate() {
        out[48 + i * 4..52 + i * 4].copy_from_slice(&v.to_ne_bytes());
    }
    for (i, v) in jitter.iter().enumerate() {
        out[112 + i * 4..116 + i * 4].copy_from_slice(&v.to_ne_bytes());
    }
    let weight = if settings.temporal {
        (settings.temporal_weight.clamp(0.0, 0.995) * motion_scale.clamp(0.0, 1.0)).min(0.995)
    } else {
        0.0
    };
    out[120..124].copy_from_slice(&weight.to_ne_bytes());
    out
}

/// Halton 低差异序列（base 2/3）：抖动在 [0,1)，减 0.5 得像素内偏移。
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
