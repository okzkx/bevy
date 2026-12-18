//! 自动曝光强类型控制面：原子设置校验 + fence 同步状态读回。

use bevy::prelude::World;
use serde::Deserialize;

use ash_render_core::core::port_error::{port_internal, port_res, port_res_mut, PortError};
use ash_render_core::core::frame_pool::FramePool;

use super::super::config::{ExposureMode, ExposureSettings};
use super::super::post_gpu::PostGpu;

/// `exposure_set` 的可省字段（全缺省 = 报错；缺省字段保持现值）。
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ExposureSetParams {
    pub mode: Option<String>,
    pub key: Option<f32>,
    pub min_scale: Option<f32>,
    pub max_scale: Option<f32>,
    pub rate_brighten: Option<f32>,
    pub rate_darken: Option<f32>,
}

impl ExposureSetParams {
    fn is_empty(&self) -> bool {
        self.mode.is_none()
            && self.key.is_none()
            && self.min_scale.is_none()
            && self.max_scale.is_none()
            && self.rate_brighten.is_none()
            && self.rate_darken.is_none()
    }
}

/// GPU 读回的曝光适应状态（`adapted_log2` / `scale` / `avg_log2` / `initialized`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExposureStateReading {
    pub adapted_log2: f32,
    pub scale: f32,
    pub avg_log2: f32,
    pub initialized: bool,
}

impl ExposureStateReading {
    #[must_use]
    pub fn from_raw(raw: [f32; 4]) -> Self {
        Self {
            adapted_log2: raw[0],
            scale: raw[1],
            avg_log2: raw[2],
            initialized: raw[3] > 0.5,
        }
    }
}

/// `exposure_get` 返回的强类型快照（设置 + 最近已完成帧槽读回状态）。
#[derive(Clone, Copy, Debug)]
pub struct ExposureSnapshot {
    pub settings: ExposureSettings,
    pub state: ExposureStateReading,
}

/// `exposure_set` 返回的已应用字段与当前完整设置。
#[derive(Clone, Debug)]
pub struct ExposureSetResult {
    pub applied_mode: Option<ExposureMode>,
    pub applied_key: Option<f32>,
    pub applied_min_scale: Option<f32>,
    pub applied_max_scale: Option<f32>,
    pub applied_rate_brighten: Option<f32>,
    pub applied_rate_darken: Option<f32>,
    pub current: ExposureSettings,
}

fn check_scalar(name: &str, v: f32, allow_zero: bool) -> Result<(), PortError> {
    let ok = v.is_finite() && if allow_zero { v >= 0.0 } else { v > 0.0 };
    if !ok {
        let sign = if allow_zero { "非负" } else { "正" };
        return Err(PortError::invalid_params(format!(
            "{name} 须为{sign}有限值"
        )));
    }
    Ok(())
}

/// 原子校验并写入自动曝光参数（`min_scale > max_scale` 在写入前拒绝，不留半改态）。
///
/// # Errors
/// 参数全空、非法模式名、非正/负/非有限标量、`min_scale > max_scale` 或资源缺席。
pub fn apply_exposure_settings(
    p: ExposureSetParams,
    world: &mut World,
) -> Result<ExposureSetResult, PortError> {
    if p.is_empty() {
        return Err(PortError::invalid_params(
            "params 缺失：需要 mode/key/min_scale/max_scale/rate_brighten/rate_darken 之一",
        ));
    }

    // ---- 阶段 1：对照当前基线做全量原子校验 ----
    let parsed_mode = match p.mode.as_deref() {
        Some(name) => Some(
            ExposureMode::parse_name(name)
                .ok_or_else(|| PortError::invalid_params(format!("mode 未知值 '{name}'")))?,
        ),
        None => None,
    };
    if let Some(v) = p.key {
        check_scalar("key", v, false)?;
    }
    if let Some(v) = p.min_scale {
        check_scalar("min_scale", v, false)?;
    }
    if let Some(v) = p.max_scale {
        check_scalar("max_scale", v, false)?;
    }
    if let Some(v) = p.rate_brighten {
        check_scalar("rate_brighten", v, true)?;
    }
    if let Some(v) = p.rate_darken {
        check_scalar("rate_darken", v, true)?;
    }
    let current_before = *port_res::<ExposureSettings>(world)?;
    let next_min = p.min_scale.unwrap_or(current_before.min_scale);
    let next_max = p.max_scale.unwrap_or(current_before.max_scale);
    if next_min > next_max {
        return Err(PortError::invalid_params("min_scale 不得大于 max_scale"));
    }

    // ---- 阶段 2：原子提交 ----
    let mut settings = port_res_mut::<ExposureSettings>(world)?;
    if let Some(v) = parsed_mode {
        settings.mode = v;
    }
    if let Some(v) = p.key {
        settings.key = v;
    }
    if let Some(v) = p.min_scale {
        settings.min_scale = v;
    }
    if let Some(v) = p.max_scale {
        settings.max_scale = v;
    }
    if let Some(v) = p.rate_brighten {
        settings.rate_brighten = v;
    }
    if let Some(v) = p.rate_darken {
        settings.rate_darken = v;
    }
    Ok(ExposureSetResult {
        applied_mode: parsed_mode,
        applied_key: p.key,
        applied_min_scale: p.min_scale,
        applied_max_scale: p.max_scale,
        applied_rate_brighten: p.rate_brighten,
        applied_rate_darken: p.rate_darken,
        current: *settings,
    })
}

/// 读回最近已完成曝光提交帧槽的适应状态（`[adapted_log2, scale, avg_log2, initialized]`）。
///
/// 先按 `FramePool::wait_slot_fence(slot)` 等该槽 GPU 写完再读，消除主机与在飞提交的竞争。
pub fn read_exposure_state(world: &mut World) -> Result<[f32; 4], PortError> {
    let slot = {
        let submitted = port_res::<PostGpu>(world)?
            .exposure()
            .last_submitted_slot();
        let frames = port_res::<FramePool>(world)?;
        let slot = submitted.unwrap_or_else(|| frames.current_index());
        frames
            .wait_slot_fence(slot)
            .map_err(port_internal("等待曝光帧槽 fence 失败"))?;
        slot
    };
    port_res_mut::<PostGpu>(world)?
        .exposure_mut()
        .read_state(slot)
        .map_err(port_internal("曝光状态读失败"))
}

/// 读取曝光设置与同步后的适应状态快照。
pub fn read_exposure_snapshot(world: &mut World) -> Result<ExposureSnapshot, PortError> {
    let raw = read_exposure_state(world)?;
    let settings = *port_res::<ExposureSettings>(world)?;
    Ok(ExposureSnapshot {
        settings,
        state: ExposureStateReading::from_raw(raw),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure_port_rejects_inverted_scale_bounds_atomically() {
        let mut world = World::new();
        let initial = ExposureSettings::default();
        world.insert_resource(initial);

        let err = apply_exposure_settings(
            ExposureSetParams {
                mode: Some("manual".into()),
                key: Some(0.1),
                min_scale: Some(5.0),
                max_scale: Some(2.0),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err, PortError::InvalidParams(_)));
        // 关键：前面的 mode 和 key 均未被污染
        assert_eq!(*world.resource::<ExposureSettings>(), initial);

        let err_nan = apply_exposure_settings(
            ExposureSetParams {
                rate_darken: Some(f32::INFINITY),
                ..Default::default()
            },
            &mut world,
        )
        .unwrap_err();
        assert!(matches!(err_nan, PortError::InvalidParams(_)));
        assert_eq!(*world.resource::<ExposureSettings>(), initial);
    }
}
