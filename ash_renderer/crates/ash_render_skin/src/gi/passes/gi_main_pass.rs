//! 表面缓存全局光照主通道（[`GiMainPass`]）：挂在 `RenderPassEvent::PreLighting`（`order = 100`），
//! 执行世界体素缓存更新、辐射估计、滤波与屏幕消费链，并精确打点 `GiWorldPrep..SurfaceCache`。

use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};
use ash_render_core::stats::gpu_timer::TimestampPoint;

use super::frame_draw::GiFrameDraw;

/// GI 主通道在 `PreLighting` 注入点的排序值（排在 SSAO=200 与 ScreenShadow=300 之前）。
const GI_MAIN_ORDER: i32 = 100;

/// 表面缓存 GI 主录制通道（由 [`super::super::GiFeature`] 持有并在每帧 `prepare` 中刷新）。
#[derive(Default)]
pub struct GiMainPass {
    draw: Option<GiFrameDraw>,
}

impl GiMainPass {
    pub(crate) fn set_draw(&mut self, draw: Option<GiFrameDraw>) {
        self.draw = draw;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }
}

impl RenderPass for GiMainPass {
    fn id(&self) -> &'static str {
        "gi_main"
    }

    fn label(&self) -> &'static str {
        "表面缓存全局光照（SCGI）"
    }

    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::PreLighting
    }

    fn order(&self) -> i32 {
        GI_MAIN_ORDER
    }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        if let Some(draw) = &self.draw {
            draw.record(ctx.device, ctx.cb, ctx.frame_mark());
        }
        ctx.mark_timestamp(TimestampPoint::SurfaceCache);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gi_main_pass_targets_pre_lighting_at_order_100() {
        let pass = GiMainPass::default();
        assert_eq!(pass.id(), "gi_main");
        assert_eq!(pass.event(), RenderPassEvent::PreLighting);
        assert_eq!(pass.order(), 100);
        assert!(!pass.has_draw());
    }
}
