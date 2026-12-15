//! `ash_renderer/frame_dump`：委托 [`crate::render::post_port::readback_ldr_frame`] 读回
//! LDR 后链目标并经 [`crate::common::ppm::encode_rgba8_ppm`] 写 P6 PPM，零 GPU 句柄穿透与 `.expect()`。

use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use ash_macros::system;

use crate::common::ppm::encode_rgba8_ppm;
use crate::remote::common::params::{internal_err, invalid_params, parse_params, port_err};
use crate::render::post_port::readback_ldr_frame;
use crate::render::MAX_FRAMES_IN_FLIGHT;

#[derive(serde::Deserialize)]
struct FrameDumpParams {
    path: String,
    #[serde(default)]
    slot: Option<u32>,
}

/// `ash_renderer/frame_dump`：读回 LDR 后链目标并写 PPM（tonemap 后、SMAA/overlay 前）。
#[system]
pub(crate) fn frame_dump(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: FrameDumpParams = parse_params(params, "params 缺失：需要 path（写 .ppm）")?;
    let slot = check_slot(p.slot.unwrap_or(0) as usize)?;
    dump_ldr_frame(world, &p.path, slot)
}

/// 槽号越界检查（`frame_dump` 与 `gi_dump` 共用）。
pub(crate) fn check_slot(slot: usize) -> Result<usize, bevy::remote::BrpError> {
    if slot >= MAX_FRAMES_IN_FLIGHT {
        return Err(invalid_params(format!(
            "slot {slot} 越界（帧槽 0..{MAX_FRAMES_IN_FLIGHT}）"
        )));
    }
    Ok(slot)
}

/// 读回 LDR 后链目标并写 PPM（`frame_dump` 与 `gi_dump` 共用同一条读回通道）。
pub(crate) fn dump_ldr_frame(world: &mut World, path: &str, slot: usize) -> BrpResult {
    let frame = readback_ldr_frame(world, slot).map_err(port_err)?;
    let ppm = encode_rgba8_ppm(frame.width, frame.height, &frame.rgba)
        .map_err(internal_err("编码 PPM 失败"))?;
    std::fs::write(path, &ppm).map_err(|e| internal_err("写 PPM 失败")(e))?;
    Ok(json!({
        "path": path,
        "width": frame.width as usize,
        "height": frame.height as usize,
        "slot": slot,
        "bytes": ppm.len(),
        "color_space": "linear_srgb",
        "display_encoding": "srgb",
        "includes_smaa": false,
        "includes_overlay": false,
    }))
}
