//! 阴影控制面读口：`shadow_stats` 的类型化 UBO 解码与 DEVICE_LOCAL 标记按需一次性回读。

use bevy::math::{Vec3, Vec4};
use bevy::prelude::World;

use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::one_shot_readback::readback_buffer_range;
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::core::port_error::{
    port_internal as internal_err, port_res as res, port_u32_at as u32_at, PortError,
};
use ash_render_core::feature_pass::RenderFeatureHost;
use ash_render_core::resident::tables::instance_table::InstanceTable;
use ash_render_core::stats::gpu_timer::ShadowGpuTimings;
use ash_render_core::stats::perf_ledger::PerfLedger;

use super::super::config::{ShadowSettings, SHADOW_CASCADES};
use super::super::passes::ShadowCacheStats;
use super::super::resources::{
    decode_shadow_ubo, SHADOW_COUNTS_SIZE, SHADOW_COUNTS_WORDS, SHADOW_UBO_SIZE,
};
use super::super::shadow_feature::ShadowFeature;
use super::super::shadow_gpu::ShadowUiSnapshot;

/// 实例世界 AABB（min / max，米）。
pub type WorldAabb = ([f32; 3], [f32; 3]);

/// AABB 与六平面视锥的保守可见判定。
fn aabb_in_frustum(planes: &[Vec4; 6], min: Vec3, max: Vec3) -> bool {
    !planes.iter().any(|&plane| {
        let p = Vec3::new(
            if plane.x >= 0.0 { max.x } else { min.x },
            if plane.y >= 0.0 { max.y } else { min.y },
            if plane.z >= 0.0 { max.z } else { min.z },
        );
        plane.truncate().dot(p) + plane.w < 0.0
    })
}

/// 单个级联的 GPU 读回与 CPU 参照对照结果。
pub struct ShadowCascadeStats {
    pub gpu_visible: u32,
    pub cpu_visible: u32,
    pub mismatches: u32,
    pub view_proj: Vec<Vec<f32>>,
    pub texel_world: f32,
    pub inv_span: f32,
    pub planes: Vec<[f32; 4]>,
}

/// 单个帧槽的阴影回读快照。
pub struct ShadowSlotStats {
    pub slot: usize,
    pub splits: Vec<f32>,
    pub compact: bool,
    pub opaque_commands: Vec<u32>,
    pub double_sided_commands: Vec<u32>,
    pub mask_commands: Vec<u32>,
    pub cascades: Vec<ShadowCascadeStats>,
}

/// 解码后的三通道阴影命令计数（单面/主不透明、双面不透明、MASK）。
struct DecodedShadowCounts {
    opaque: [u32; SHADOW_CASCADES],
    double_sided: [u32; SHADOW_CASCADES],
    mask: [u32; SHADOW_CASCADES],
}

/// 解码 48B 压缩计数镜像为三通道（单面/主不透明 c0..3、双面不透明 c0..3、MASK c0..2+0）。
fn decode_shadow_counts(count_bytes: &[u8]) -> Result<DecodedShadowCounts, PortError> {
    let mut words = [0u32; SHADOW_COUNTS_WORDS];
    for (k, v) in words.iter_mut().enumerate() {
        *v = u32_at(count_bytes, k * 4)?;
    }
    Ok(DecodedShadowCounts {
        opaque: [words[0], words[1], words[2], words[3]],
        double_sided: [words[4], words[5], words[6], words[7]],
        mask: [words[8], words[9], words[10], 0],
    })
}

/// `shadow_stats` 的纯数据快照（零 GPU 句柄）。
pub struct ShadowStatsSnapshot {
    pub enabled: bool,
    pub force_update: bool,
    pub settings: ShadowSettings,
    pub map_size: u32,
    pub depth_format: &'static str,
    pub depth_vram_bytes: u64,
    pub rt_supported: bool,
    pub rt_active: bool,
    pub bound: u32,
    pub timings_ms: ShadowGpuTimings,
    pub cache: ShadowCacheStats,
    pub slots: Vec<ShadowSlotStats>,
}

/// 供调试界面只读查询当前阴影运行时诊断快照（经 `RenderFeatureHost` 解耦查靶）。
#[must_use]
pub fn ui_snapshot(host: &RenderFeatureHost) -> Option<ShadowUiSnapshot> {
    host.feature::<ShadowFeature>().map(ShadowFeature::ui_snapshot)
}

/// 读回全部帧槽的阴影 UBO、DEVICE_LOCAL 标记环（按需一次性 staging）与压缩计数。
pub fn read_shadow_stats(
    world: &mut World,
    boxes: &[(u32, WorldAabb)],
) -> Result<ShadowStatsSnapshot, PortError> {
    let settings = res::<ShadowSettings>(world)?.clone();
    let (enabled, force_update, min_caster_texels) =
        (settings.enabled, settings.force_update, settings.min_caster_texels);
    let ui_snap = res::<RenderFeatureHost>(world)?
        .feature::<ShadowFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 ShadowFeature"))?
        .ui_snapshot();
    let cache = ui_snap.cache;
    let timings_ms = world
        .get_resource::<PerfLedger>()
        .and_then(|p| p.latest())
        .map(|s| ShadowGpuTimings {
            depth_total_ms: s.gpu_shadow_ms,
            build_ms: s.gpu_shadow_build_ms,
            c0_ms: s.gpu_shadow_c0_ms,
            c1_ms: s.gpu_shadow_c1_ms,
            c2_ms: s.gpu_shadow_c2_ms,
            c3_ms: s.gpu_shadow_c3_ms,
            eval_ms: s.gpu_shadow_eval_ms,
        })
        .unwrap_or_default();
    let bound = res::<InstanceTable>(world)?.used_object_slots();
    let max_slot = boxes
        .iter()
        .map(|(slot, _)| *slot as usize + 1)
        .max()
        .unwrap_or(0);
    let mark_bytes_needed = max_slot * SHADOW_CASCADES * 4;
    let mut slots = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);

    let frames = res::<FramePool>(world)?;
    let ctx = res::<Context>(world)?;
    let targets = res::<RenderFeatureHost>(world)?
        .feature::<ShadowFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 ShadowFeature"))?
        .gpu()
        .targets();

    for frame_slot in 0..MAX_FRAMES_IN_FLIGHT {
        // 读取该槽 UBO、压缩计数与设备侧标记前先等待帧槽 fence 完成，消除在飞竞争。
        frames
            .wait_slot_fence(frame_slot)
            .map_err(internal_err("等待阴影帧槽 fence 失败"))?;
        let compact = targets.compact();
        let built_mask = targets.built_cascades_mask(frame_slot);
        let mark_handle = targets.mark_handle(frame_slot);
        let mut ubo_bytes = [0u8; SHADOW_UBO_SIZE as usize];
        targets
            .ubo_ref(frame_slot)
            .read(0, &mut ubo_bytes)
            .map_err(internal_err("shadow UBO 读失败"))?;
        let mut count_bytes = [0u8; SHADOW_COUNTS_SIZE as usize];
        targets
            .counts_readback_ref(frame_slot)
            .read(0, &mut count_bytes)
            .map_err(internal_err("shadow 压缩计数镜像读失败"))?;
        let mut gpu_marks = vec![0u8; mark_bytes_needed];
        if mark_bytes_needed > 0 && built_mask != 0 {
            readback_buffer_range(ctx, mark_handle, 0, &mut gpu_marks)
                .map_err(|e| PortError::Internal(format!("shadow DEVICE_LOCAL 标记回读失败: {e}")))?;
        }

        let decoded = decode_shadow_ubo(&ubo_bytes)?;
        let counts = decode_shadow_counts(&count_bytes)?;

        let mut mismatches = [0u32; SHADOW_CASCADES];
        let mut gpu_visible = [0u32; SHADOW_CASCADES];
        let mut cpu_visible = [0u32; SHADOW_CASCADES];
        // 与 `shaders/scene/shadow/shadow_build.wgsl::cascade_visible` 同源的级联投射体尺寸系数。
        let tier_scales = [0.0_f32, 0.5, 2.0, 4.5];
        if built_mask != 0 {
            for (slot, (wmin, wmax)) in boxes {
                let mn: Vec3 = (*wmin).into();
                let mx: Vec3 = (*wmax).into();
                let diag = (mx - mn).length();
                for c in 0..SHADOW_CASCADES {
                    if (built_mask & (1u8 << c)) == 0 {
                        continue;
                    }
                    let gpu_vis = u32_at(&gpu_marks, *slot as usize * 16 + c * 4)? == 1;
                    let size_ok = c == 0
                        || min_caster_texels <= 0.0
                        || diag >= min_caster_texels * tier_scales[c] * decoded.texel_world[c];
                    let cpu_vis = size_ok && aabb_in_frustum(&decoded.planes[c], mn, mx);
                    gpu_visible[c] += u32::from(gpu_vis);
                    cpu_visible[c] += u32::from(cpu_vis);
                    mismatches[c] += u32::from(gpu_vis != cpu_vis);
                }
            }
        }

        let cascades = (0..SHADOW_CASCADES)
            .map(|c| ShadowCascadeStats {
                gpu_visible: gpu_visible[c],
                cpu_visible: cpu_visible[c],
                mismatches: mismatches[c],
                view_proj: decoded.view_proj_rows[c].clone(),
                texel_world: decoded.texel_world[c],
                inv_span: decoded.inv_span[c],
                planes: decoded.planes[c].iter().map(|p| p.to_array()).collect(),
            })
            .collect();

        slots.push(ShadowSlotStats {
            slot: frame_slot,
            splits: decoded.splits.to_vec(),
            compact,
            opaque_commands: counts.opaque.to_vec(),
            double_sided_commands: counts.double_sided.to_vec(),
            mask_commands: counts.mask.to_vec(),
            cascades,
        });
    }

    Ok(ShadowStatsSnapshot {
        enabled,
        force_update,
        settings,
        map_size: ui_snap.map_size,
        depth_format: ui_snap.depth_format,
        depth_vram_bytes: ui_snap.depth_vram_bytes,
        rt_supported: ui_snap.rt_supported,
        rt_active: ui_snap.rt_active,
        bound,
        timings_ms,
        cache,
        slots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_common::bytes::put_u32;

    #[test]
    fn decode_shadow_counts_unpacks_three_channels_and_zeroes_reserved_slot() {
        let mut bytes = [0u8; SHADOW_COUNTS_SIZE as usize];
        let words: [u32; SHADOW_COUNTS_WORDS] = [
            10, 20, 30, 40, // 单面不透明 c0..3
            100, 200, 300, 400, // 双面不透明 c0..3
            7, 13, 5, 999, // MASK c0..2 + 预留槽（应忽略）
        ];
        for (i, w) in words.iter().enumerate() {
            put_u32(&mut bytes, i * 4, *w);
        }
        let counts = decode_shadow_counts(&bytes).expect("48B 计数缓冲必须成功解码");
        assert_eq!(counts.opaque, [10, 20, 30, 40]);
        assert_eq!(counts.double_sided, [100, 200, 300, 400]);
        assert_eq!(counts.mask, [7, 13, 5, 0]);
    }
}
