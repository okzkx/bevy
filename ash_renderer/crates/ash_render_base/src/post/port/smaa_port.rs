//! SMAA 强类型控制面：`apply_smaa_settings` 与 LDR 帧目标回读 `readback_ldr_frame`。

use bevy::prelude::World;

use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::core::port_error::{port_internal, port_res_mut, PortError};

use super::super::config::SmaaSettings;
use super::super::post_gpu::PostGpu;

/// `readback_ldr_frame` 返回的 LDR 帧 RGBA8 像素数据与物理尺寸。
#[derive(Clone, Debug)]
pub struct LdrFrameReadback {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 读回指定帧槽的 LDR 后链目标（tonemap 后、SMAA 前；先校验已提交并等该槽 fence）。
///
/// # Errors
/// 槽号越界、该槽尚未提交渲染、Vulkan 资源缺席或 GPU 读回失败。
pub fn readback_ldr_frame(world: &World, slot: usize) -> Result<LdrFrameReadback, PortError> {
    if slot >= MAX_FRAMES_IN_FLIGHT {
        return Err(PortError::invalid_params(format!(
            "slot {slot} 越界（帧槽 0..{MAX_FRAMES_IN_FLIGHT}）"
        )));
    }
    let (Some(ctx), Some(post), Some(frames)) = (
        world.get_resource::<Context>(),
        world.get_resource::<PostGpu>(),
        world.get_resource::<FramePool>(),
    ) else {
        return Err(PortError::invalid_params(
            "Vulkan 资源缺席——SMAA/LDR 目标未初始化",
        ));
    };
    let smaa = post.smaa();
    if !smaa.is_ldr_submitted(slot) {
        return Err(PortError::invalid_params(format!(
            "帧槽 {slot} 尚未完成渲染提交，暂无可回读 LDR 画面"
        )));
    }
    frames
        .wait_slot_fence(slot)
        .map_err(port_internal("等待 LDR 帧槽 fence 失败"))?;
    let rgba = smaa
        .readback_ldr(ctx, slot)
        .map_err(port_internal("LDR 帧读回失败"))?;
    let extent = smaa.ldr_extent();
    Ok(LdrFrameReadback {
        width: extent.width,
        height: extent.height,
        rgba,
    })
}

/// `smaa_set` 返回的新状态与前值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmaaSetResult {
    pub enabled: bool,
    pub previous: bool,
}

/// 切换 SMAA 开关并返回前值。
///
/// # Errors
/// `SmaaSettings` 资源缺席。
pub fn apply_smaa_settings(enabled: bool, world: &mut World) -> Result<SmaaSetResult, PortError> {
    let mut settings = port_res_mut::<SmaaSettings>(world)?;
    let previous = std::mem::replace(&mut settings.enabled, enabled);
    Ok(SmaaSetResult { enabled, previous })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smaa_port_returns_previous_state() {
        let mut world = World::new();
        world.insert_resource(SmaaSettings { enabled: true });
        let r = apply_smaa_settings(false, &mut world).unwrap();
        assert_eq!(
            r,
            SmaaSetResult {
                enabled: false,
                previous: true
            }
        );
        assert!(!world.resource::<SmaaSettings>().enabled);
    }
}
