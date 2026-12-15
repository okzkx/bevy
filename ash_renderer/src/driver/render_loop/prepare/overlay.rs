//! overlay 绘制的帧侧单元：取用束（[`OverlayInput`]）与本帧 UI 绘制备料（[`create_overlay_draw`]）。

use bevy::{ecs::system::SystemParam, prelude::*};

use ash::vk;

use crate::{
    overlay::{paint_overlay, OverlayLogState, PaintOverlayCtx, UiDrawData},
    render::{BindlessTextureTable, BufferHandle, Context, OverlayGpu, UiPaint, Uploader},
};

/// overlay 绘制输入：UI CPU 数据可缺席，自治 GPU 资源 [`OverlayGpu`] 始终存在。
#[derive(SystemParam)]
pub(in crate::driver) struct OverlayInput<'w, 's> {
    pub(in crate::driver) ui: Option<UiDrawData<'w>>,
    pub(in crate::driver) gpu: ResMut<'w, OverlayGpu>,
    pub(in crate::driver) paint_log: Local<'s, OverlayLogState>,
}

/// UI 绘制产出：绘制参数 + 该帧槽的顶点/索引环句柄（None = UI 缺席，UI 段整段跳过）。
pub(in crate::driver) type UiDrawOutput = Option<(UiPaint, (BufferHandle, BufferHandle))>;

/// 本帧 UI 绘制备料：图集整传（可能多一张 transfer 票据，本帧 `upload_wait` 快照必须在此后取）
/// → 镶嵌 → 顶点环写入。UI 数据缺席 = `None`（`record_frame` 的 UI 段整段跳过）。
pub(in crate::driver) fn create_overlay_draw(
    ctx: &Context,
    tables: &mut BindlessTextureTable,
    uploader: &mut Uploader,
    overlay: &mut OverlayInput,
    slot: usize,
    extent: vk::Extent2D,
) -> Result<UiDrawOutput, BevyError> {
    let Some(mut ui_data) = overlay.ui.take() else {
        return Ok(None);
    };
    let ui_buffers = overlay.gpu.buffers(slot);
    let paint = paint_overlay(PaintOverlayCtx {
        ctx,
        egui: &ui_data.egui,
        frame: &mut ui_data.frame,
        mirror: &mut ui_data.mirror,
        gpu: &mut overlay.gpu,
        tables,
        uploader,
        slot,
        screen_px: [extent.width, extent.height],
        log: &mut overlay.paint_log,
    })?;
    Ok(paint.map(|p| (p, ui_buffers)))
}
