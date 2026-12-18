//! `ray_tracing_dump` 控制面：使用公共 `one_shot_readback::readback_image_region`（自动恢复
//! `GENERAL` 布局）与 `common::ppm`（零 `.expect()`）把调试图落盘为 PPM (P6)。

use std::path::Path;

use ash::vk;
use bevy::prelude::World;

use ash_common::bytes::half_to_f32;
use ash_common::ppm::encode_rgb8_ppm;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::one_shot_readback::readback_image_region;
use ash_render_core::core::port_error::{port_internal as internal_err, port_res as res, PortError};
use ash_render_core::core::frame_pool::FramePool;

use super::super::config::RayTracingSettings;
use super::super::ray_tracing_gpu::RayTracingGpu;

/// `ash_renderer/ray_tracing_dump` 请求参数。
#[derive(serde::Deserialize)]
pub struct RayTracingDumpParams {
    pub path: String,
    #[serde(default)]
    pub view: Option<u32>,
}

/// `ash_renderer/ray_tracing_dump` 结构化返回。
#[derive(Clone, Debug)]
pub struct RayTracingDumpResult {
    pub path: String,
    pub width: usize,
    pub height: usize,
    pub view: u32,
    pub slot: usize,
    pub bytes: usize,
}

/// 回读最近一次已提交的 RGBA16F 调试图并转存为二进制 PPM (P6)。
///
/// # Errors
/// 视图不符、光线求交/调试图未开启或尚未完成首帧录制、回读或写盘失败。
pub fn read_ray_tracing_dump(
    p: RayTracingDumpParams,
    world: &mut World,
) -> Result<RayTracingDumpResult, PortError> {
    let ctx = res::<Context>(world)?;
    let settings = world
        .get_resource::<RayTracingSettings>()
        .map_or_else(RayTracingSettings::default, |s| *s);
    if let Some(view) = p.view
        && view != settings.view
    {
        return Err(PortError::invalid_params(format!(
            "调试图当前子视图是 {}，与请求的 {view} 不符——先 ray_tracing_set {{\"enabled\":true,\"view\":{view}}} 再 dump",
            settings.view
        )));
    }
    if !settings.enabled || !ctx.ray_tracing_support().enabled() {
        return Err(PortError::invalid_params(
            "光线求交当前关闭（ray_tracing_set enabled=false 或设备不支持）——没有调试图可读",
        ));
    }
    if !settings.debug {
        return Err(PortError::invalid_params(
            "调试图未开启——先 ray_tracing_set {\"debug\":true}，等至少一帧后再 dump",
        ));
    }
    let Some(gpu) = world.get_resource::<RayTracingGpu>() else {
        return Err(PortError::invalid_params(
            "光线求交调试图资源缺席——初始化链未插入",
        ));
    };
    let targets = gpu.debug_targets();
    let Some(slot) = targets.last_submitted_slot() else {
        return Err(PortError::invalid_params(
            "调试图尚未完成首帧录制——开启 debug 后等至少一帧再 dump",
        ));
    };
    let Some(image_target) = targets.debug_image(slot) else {
        return Err(PortError::invalid_params(
            "调试图尚未分配——请确认 debug=true 且场景非空",
        ));
    };
    let extent = targets.extent();
    let image = image_target.image();
    if let Some(frames) = world.get_resource::<FramePool>() {
        frames
            .wait_slot_fence(slot)
            .map_err(internal_err("等待光线求交调试图槽位 fence 失败"))?;
    }
    // 复用统一图像回读原语：GENERAL → TRANSFER_SRC_OPTIMAL → 拷出 → 恢复 GENERAL，无布局 VUID。
    let rgba = readback_image_region(
        ctx,
        image,
        vk::ImageAspectFlags::COLOR,
        vk::ImageLayout::GENERAL,
        vk::Offset2D { x: 0, y: 0 },
        extent,
        8, // RGBA16F = 8B/px
    )
    .map_err(internal_err("光线求交调试图读回失败"))?;

    let (width, height) = (extent.width as usize, extent.height as usize);
    let mut rgb = Vec::with_capacity(width * height * 3);
    for texel in rgba.as_chunks::<2>().0.chunks(4) {
        for px in texel.iter().take(3) {
            let v = half_to_f32(u16::from_le_bytes(*px)).clamp(0.0, 1.0);
            rgb.push((v * 255.0 + 0.5) as u8);
        }
    }
    let ppm = encode_rgb8_ppm(extent.width, extent.height, &rgb)
        .map_err(internal_err("编码光线求交调试图 PPM 失败"))?;
    let path = Path::new(&p.path);
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(internal_err("创建 PPM 输出目录失败"))?;
    }
    std::fs::write(path, &ppm).map_err(internal_err("写 PPM 失败"))?;
    Ok(RayTracingDumpResult {
        path: p.path,
        width,
        height,
        view: settings.view,
        slot,
        bytes: ppm.len(),
    })
}
