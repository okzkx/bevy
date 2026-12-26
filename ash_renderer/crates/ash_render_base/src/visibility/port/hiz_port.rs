//! Hi-Z 金字塔统计与遮挡探针控制面：
//! - `read_hiz_census`：逐级或单级读回 Hi-Z 深度统计；
//! - `probe_occlusion_entries`：先按目标 mip 级缓存 GPU 回读结果（`HashMap<u32, _>`），
//!   将 N 个实体的 N 次全 GPU 停顿降至最多 `distinct_mips` 次。

use std::collections::HashMap;

use bevy::math::{Mat4, Vec2};
use bevy::prelude::World;

use ash_render_core::core::device::context::Context;
use ash_render_core::core::port_error::{port_internal, PortError};

use super::super::config::aabb_screen_rect;
use super::super::resources::{occluded_reverse_z, occlusion_mip_level, HizCensus};
use super::super::visibility_gpu::VisibilityGpu;

/// 投屏矩形钳进 `[0, screen]`，与 `lod_select.wgsl` / `occlusion.wgsl` 同式。
pub(super) fn clamp_rect_to_screen(px_min: Vec2, px_max: Vec2, screen: [f32; 2]) -> (Vec2, Vec2) {
    let screen = Vec2::from_array(screen);
    (
        px_min.clamp(Vec2::ZERO, screen),
        px_max.clamp(Vec2::ZERO, screen),
    )
}

/// 读回 Hi-Z 金字塔指定帧槽的逐级（或单级）统计。
///
/// # Errors
/// 资源缺席、level 越界或回读失败。
pub fn read_hiz_census(
    world: &World,
    slot: usize,
    level: Option<u32>,
) -> Result<Vec<HizCensus>, PortError> {
    let ctx = world
        .get_resource::<Context>()
        .ok_or_else(|| PortError::Internal("Context 缺席——Vulkan 未初始化".into()))?;
    let hiz = world
        .get_resource::<VisibilityGpu>()
        .ok_or_else(|| PortError::Internal("VisibilityGpu 资源缺席".into()))?
        .hiz();
    let levels = hiz.levels();
    if !hiz.is_slot_initialized(slot) {
        return Err(PortError::InvalidParams(format!(
            "Hi-Z 帧槽 {slot} 尚未完成归约初始化，请等待提交后再查询"
        )));
    }
    if let Some(level) = level.filter(|l| *l >= levels) {
        return Err(PortError::InvalidParams(format!(
            "level {level} 越界（金字塔 {levels} 级）"
        )));
    }
    let wanted: Vec<u32> = level
        .map(|l| vec![l])
        .unwrap_or_else(|| (0..levels).collect());
    let mut rows = Vec::with_capacity(wanted.len());
    for lv in wanted {
        let census = hiz
            .readback_level(ctx, slot, lv)
            .map_err(port_internal("Hi-Z 读回失败"))?;
        rows.push(census);
    }
    Ok(rows)
}

/// 遮挡探针单行几何输入（由调用方从 `InstanceLedger` + `MeshPool` 收集）。
pub struct OcclusionProbeInput {
    pub model: Mat4,
    pub local_aabb: ([f32; 3], [f32; 3]),
}

/// 遮挡探针单行判定结果（与 `occlusion.wgsl` 同语义）。
#[derive(Debug, PartialEq)]
pub enum OcclusionProbeOutput {
    BehindCamera,
    Probed {
        px_rect: [f32; 4],
        level: u32,
        level_size: [u32; 2],
        taps: [f32; 4],
        occluder: f32,
        obj_depth_max: f32,
        occluded: bool,
    },
}

/// 按 mip 级缓存回读并批量求值（纯执行核心，便于无设备单测验证按 mip 缓存复用次数）。
fn probe_entries_with_loader<F>(
    view_proj: &Mat4,
    screen: [f32; 2],
    levels: u32,
    entries: &[OcclusionProbeInput],
    mut load_level: F,
) -> Result<Vec<OcclusionProbeOutput>, PortError>
where
    F: FnMut(u32) -> Result<(u32, u32, Vec<f32>), PortError>,
{
    let mut mip_cache: HashMap<u32, (u32, u32, Vec<f32>)> = HashMap::new();
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some((px_min, px_max, depth_max)) = aabb_screen_rect(
            view_proj,
            &entry.model,
            entry.local_aabb.0,
            entry.local_aabb.1,
            screen,
        ) else {
            out.push(OcclusionProbeOutput::BehindCamera);
            continue;
        };
        let (px_min, px_max) = clamp_rect_to_screen(px_min, px_max, screen);
        let px_w = px_max.x - px_min.x;
        let px_h = px_max.y - px_min.y;
        let level = occlusion_mip_level(px_w, px_h, levels);
        if let std::collections::hash_map::Entry::Vacant(slot_entry) = mip_cache.entry(level) {
            slot_entry.insert(load_level(level)?);
        }
        let (lw, lh, data) = &mip_cache[&level];
        let (lw, lh) = (*lw, *lh);
        // 与 occlusion.wgsl 同源：Hi-Z 逐级按 coord * 2 归约并折入奇尾，
        // 像素 (x, y) 精确落入 (x >> (level + 1), y >> (level + 1)) 并钳至末纹素。
        let shift = level + 1;
        let max_x = lw.saturating_sub(1);
        let max_y = lh.saturating_sub(1);
        let tile_x = ((px_min.x.max(0.0) as u32) >> shift).min(max_x);
        let tile_y = ((px_min.y.max(0.0) as u32) >> shift).min(max_y);
        let (x1, y1) = ((tile_x + 1).min(max_x), (tile_y + 1).min(max_y));
        let at = |x: u32, y: u32| -> Result<f32, PortError> {
            data.get((y as usize) * (lw as usize) + (x as usize))
                .copied()
                .ok_or_else(|| {
                    PortError::Internal(format!(
                        "Hi-Z 第 {level} 级读回越界：({x},{y}) 超出 {lw}×{lh}"
                    ))
                })
        };
        let taps = [
            at(tile_x, tile_y)?,
            at(x1, tile_y)?,
            at(tile_x, y1)?,
            at(x1, y1)?,
        ];
        let occluder = taps.iter().copied().fold(f32::INFINITY, f32::min);
        out.push(OcclusionProbeOutput::Probed {
            px_rect: [px_min.x, px_min.y, px_max.x, px_max.y],
            level,
            level_size: [lw, lh],
            taps,
            occluder,
            obj_depth_max: depth_max,
            occluded: occluded_reverse_z(depth_max, occluder),
        });
    }
    Ok(out)
}

/// 对一组世界包围盒执行 Hi-Z 遮挡判定 CPU 参照（按 mip 级缓存 GPU 回读，避免 N 次全 GPU 停顿）。
///
/// # Errors
/// 资源缺席或 Hi-Z 读回失败。
pub fn probe_occlusion_entries(
    world: &World,
    view_proj: &Mat4,
    slot: usize,
    entries: &[OcclusionProbeInput],
) -> Result<Vec<OcclusionProbeOutput>, PortError> {
    let ctx = world
        .get_resource::<Context>()
        .ok_or_else(|| PortError::Internal("Context 缺席——Vulkan 未初始化".into()))?;
    let hiz = world
        .get_resource::<VisibilityGpu>()
        .ok_or_else(|| PortError::Internal("VisibilityGpu 资源缺席".into()))?
        .hiz();
    if !hiz.is_slot_initialized(slot) {
        return Err(PortError::InvalidParams(format!(
            "Hi-Z 帧槽 {slot} 尚未完成归约初始化，请等待提交后再执行遮挡探针"
        )));
    }
    let levels = hiz.levels();
    let ext = hiz.screen_extent();
    let screen = [ext.width as f32, ext.height as f32];
    probe_entries_with_loader(view_proj, screen, levels, entries, |level| {
        hiz.readback_level_raw(ctx, slot, level)
            .map_err(port_internal("Hi-Z 读回失败"))
    })
}

#[cfg(test)]
mod tests {
    use bevy::math::{Mat4, Vec3};

    use super::{probe_entries_with_loader, OcclusionProbeInput, OcclusionProbeOutput};

    /// 多个落在同一 mip 级的实体必须共享同一次 GPU 回读缓存，不能重复触发回读停顿。
    #[test]
    fn probe_occlusion_caches_mip_readbacks_across_entries() {
        let view = Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0));
        let ortho = Mat4::from_cols_array(&[
            0.5, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 1.0, 1.0,
        ]);
        let vp = ortho * view;
        let entries: Vec<OcclusionProbeInput> = (0..8)
            .map(|i| OcclusionProbeInput {
                model: Mat4::from_translation(Vec3::new(i as f32 * 0.02, 0.0, 0.0)),
                local_aabb: ([-1.0; 3], [1.0; 3]),
            })
            .collect();
        let mut load_calls = 0usize;
        let results =
            probe_entries_with_loader(&vp, [1280.0, 720.0], 10, &entries, |level| {
                load_calls += 1;
                let w = ((1280u32 / 2) >> level).max(1);
                let h = ((720u32 / 2) >> level).max(1);
                Ok((w, h, vec![0.9f32; (w * h) as usize]))
            })
            .expect("probe should succeed");
        assert_eq!(results.len(), 8);
        assert_eq!(load_calls, 1, "8 个同 mip 实体只能触发 1 次回读");
        assert!(matches!(
            results[0],
            OcclusionProbeOutput::Probed { occluded: true, .. }
        ));
    }

    /// 非 2 幂分辨率（1920×1080）跨越 y=512/768 边界时，精确移位寻址必须覆盖最底行奇尾纹素而不误剔可见物体。
    #[test]
    fn non_power_of_two_1080p_exact_shift_covers_bottom_tail_texel() {
        let screen = [1920.0_f32, 1080.0];
        let x0 = 0.0 / screen[0] * 2.0 - 1.0;
        let x1 = 256.0 / screen[0] * 2.0 - 1.0;
        let y_top = 1.0 - 2.0 * 515.0 / screen[1];
        let y_bot = 1.0 - 2.0 * 771.0 / screen[1];
        let entry = OcclusionProbeInput {
            model: Mat4::IDENTITY,
            local_aabb: ([x0, y_bot, 0.2], [x1, y_top, 0.5]),
        };
        let results = probe_entries_with_loader(&Mat4::IDENTITY, screen, 10, &[entry], |level| {
            let w = ((1920u32 / 2) >> level).max(1);
            let h = ((1080u32 / 2) >> level).max(1);
            let mut data = vec![0.9_f32; (w * h) as usize];
            if level == 7 {
                for x in 0..w as usize {
                    data[3 * w as usize + x] = 0.1;
                }
            }
            Ok((w, h, data))
        })
        .expect("1080p 探针必须成功");
        assert_eq!(results.len(), 1);
        match results[0] {
            OcclusionProbeOutput::Probed {
                level,
                occluder,
                occluded,
                ..
            } => {
                assert_eq!(level, 7);
                assert!(
                    (occluder - 0.1).abs() < 1e-6 && !occluded,
                    "精确移位应采到 y=3 背景纹素 (0.1) 并判可见，实际 occluder={occluder} occluded={occluded}"
                );
            }
            OcclusionProbeOutput::BehindCamera => panic!("不应判为相机后方"),
        }
    }
}
