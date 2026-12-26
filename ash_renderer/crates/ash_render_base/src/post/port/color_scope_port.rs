//! 颜色校验强类型控制面（零 `serde_json`）：参数原子写入与带 `slot` 守卫的 bins 快照回读。

use bevy::prelude::World;
use serde::Deserialize;

use ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT;
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::core::port_error::{port_internal, port_res, port_res_mut, PortError};

use super::super::config::{
    ColorScopeCounts, ColorScopeDomain, ColorScopeRatios, ColorScopeSettings, ColorScopeSnapshot,
};
use super::super::post_gpu::PostGpu;

/// `color_scope_set` 的可省字段（全缺省 = 报错）。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct ColorScopeSetParams {
    pub enabled: Option<bool>,
    pub once: Option<bool>,
}

/// `color_scope_set` 返回的当前状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorScopeSetResult {
    pub enabled: bool,
    pub once: bool,
}

/// `color_scope_get` 的可省字段。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct ColorScopeGetParams {
    /// 帧槽；缺省用最近一次录制的槽。
    pub slot: Option<u32>,
    /// 为真则请求下一帧重采一次（不打开总开关）。
    pub force: Option<bool>,
    /// 是否带 CbCr 64×64 全量（默认 true）。
    pub cbcr: Option<bool>,
}

/// 单域强类型统计快照。
#[derive(Clone, Debug)]
pub struct ColorScopeDomainSnapshot {
    pub axis: &'static str,
    pub luma: Vec<u32>,
    pub rgb: [Vec<u32>; 3],
    pub counts: ColorScopeCounts,
    pub ratios: Option<ColorScopeRatios>,
    pub mean_axis: Option<f32>,
}

/// `color_scope_get` 返回的强类型完整快照（由 `remote/features/color_scope.rs` 序列化）。
#[derive(Clone, Debug)]
pub struct ColorScopeReadSnapshot {
    pub magic_ok: bool,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bins_u32: usize,
    pub frame_index: u64,
    pub frame_age: u64,
    pub stale: bool,
    pub exposure_state: [f32; 4],
    pub domain_a: ColorScopeDomainSnapshot,
    pub domain_b: ColorScopeDomainSnapshot,
    pub domain_c: ColorScopeDomainSnapshot,
    pub cbcr: Option<Vec<u32>>,
    pub enabled: bool,
    pub once: bool,
    pub requested: bool,
    pub slot: usize,
}

fn resolve_slot(requested: Option<u32>, last_slot: usize) -> Result<usize, PortError> {
    match requested {
        Some(s) => {
            let slot = s as usize;
            if slot >= MAX_FRAMES_IN_FLIGHT {
                return Err(PortError::invalid_params(format!(
                    "slot {s} 越界（有效范围 0..{MAX_FRAMES_IN_FLIGHT}）"
                )));
            }
            Ok(slot)
        }
        None => Ok(last_slot),
    }
}

fn build_domain(snapshot: &ColorScopeSnapshot, domain: ColorScopeDomain) -> ColorScopeDomainSnapshot {
    ColorScopeDomainSnapshot {
        axis: domain.axis_name(),
        luma: snapshot.luma(domain).to_vec(),
        rgb: [
            snapshot.rgb(domain, 0).to_vec(),
            snapshot.rgb(domain, 1).to_vec(),
            snapshot.rgb(domain, 2).to_vec(),
        ],
        counts: snapshot.counts(domain),
        ratios: snapshot.ratios(domain),
        mean_axis: snapshot.mean_axis(domain),
    }
}

/// `ash_renderer/color_scope_set`：颜色校验总开关与单帧采样。
///
/// # Errors
/// 参数全缺省或 `ColorScopeSettings` 资源缺席。
pub fn apply_color_scope_settings(
    p: ColorScopeSetParams,
    world: &mut World,
) -> Result<ColorScopeSetResult, PortError> {
    if p.enabled.is_none() && p.once.is_none() {
        return Err(PortError::invalid_params(
            "params 缺失：需要 enabled 或 once 之一（可同时给）",
        ));
    }
    let mut settings = port_res_mut::<ColorScopeSettings>(world)?;
    if let Some(enabled) = p.enabled {
        settings.enabled = enabled;
    }
    if let Some(once) = p.once {
        settings.once = once;
    }
    Ok(ColorScopeSetResult {
        enabled: settings.enabled,
        once: settings.once,
    })
}

/// `ash_renderer/color_scope_get`：校验 `slot` 并等待对应帧槽 fence，读回主机镜像 bins 快照。
///
/// # Errors
/// `slot` 越界、资源缺席、fence 等待或镜像缓冲读回失败。
pub fn read_color_scope_snapshot(
    p: ColorScopeGetParams,
    world: &mut World,
) -> Result<ColorScopeReadSnapshot, PortError> {
    let slot = {
        let targets = port_res::<PostGpu>(world)?.color_scope();
        resolve_slot(p.slot, targets.last_submitted_slot().unwrap_or(0))?
    };
    let requested = p.force.unwrap_or(false);
    if requested {
        port_res_mut::<ColorScopeSettings>(world)?.once = true;
    }
    let frames = port_res::<FramePool>(world)?;
    let targets = port_res::<PostGpu>(world)?.color_scope();
    let settings = port_res::<ColorScopeSettings>(world)?;
    frames
        .wait_slot_fence(slot)
        .map_err(port_internal("等待颜色校验帧槽 fence 失败"))?;
    let snapshot = targets
        .read_readback_slot(slot)
        .map_err(port_internal("颜色校验 bins 读失败"))?;
    // 使用最近已提交采样帧号计算帧龄，最新采样槽帧龄精确为 0。
    let frame_age = targets
        .last_submitted_frame()
        .map_or(0, |latest| latest.saturating_sub(snapshot.frame_index()));
    let (width, height) = snapshot.extent();
    let include_cbcr = p.cbcr.unwrap_or(true);
    Ok(ColorScopeReadSnapshot {
        magic_ok: snapshot.magic_ok(),
        width,
        height,
        stride: snapshot.header[1],
        bins_u32: snapshot.bins.len(),
        frame_index: snapshot.frame_index(),
        frame_age,
        stale: frame_age > 4,
        exposure_state: snapshot.exposure_state(),
        domain_a: build_domain(&snapshot, ColorScopeDomain::A),
        domain_b: build_domain(&snapshot, ColorScopeDomain::B),
        domain_c: build_domain(&snapshot, ColorScopeDomain::C),
        cbcr: include_cbcr.then(|| snapshot.cbcr().to_vec()),
        enabled: settings.enabled,
        once: settings.once,
        requested,
        slot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_scope_port_validates_slot_and_empty_params() {
        assert_eq!(resolve_slot(None, 1).unwrap(), 1);
        assert_eq!(resolve_slot(Some(0), 1).unwrap(), 0);
        assert!(matches!(
            resolve_slot(Some(MAX_FRAMES_IN_FLIGHT as u32), 0),
            Err(PortError::InvalidParams(_))
        ));

        let mut world = World::new();
        world.insert_resource(ColorScopeSettings::default());
        assert!(matches!(
            apply_color_scope_settings(ColorScopeSetParams::default(), &mut world),
            Err(PortError::InvalidParams(_))
        ));
        let ok = apply_color_scope_settings(
            ColorScopeSetParams {
                enabled: Some(true),
                once: None,
            },
            &mut world,
        )
        .unwrap();
        assert!(ok.enabled && !ok.once);
    }
}
