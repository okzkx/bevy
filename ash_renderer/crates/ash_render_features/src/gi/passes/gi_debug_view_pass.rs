//! 表面缓存全局光照调试叠图通道（[`GiDebugViewPass`]）：挂在 `RenderPassEvent::AfterPostLdr`（`order = 100`），
//! 在后处理产出只读 LDR 之后按调试视图开关覆写面片/体素线框可视化。

use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};

use super::debug_view::GiViewDraw;

/// GI 调试视图在 `AfterPostLdr` 注入点的排序值。
const GI_DEBUG_VIEW_ORDER: i32 = 100;

/// 表面缓存 GI 调试视图通道（由 [`super::super::GiFeature`] 持有并在每帧 `prepare` 中刷新）。
#[derive(Default)]
pub struct GiDebugViewPass {
    draw: Option<GiViewDraw>,
}

impl GiDebugViewPass {
    pub(crate) fn set_draw(&mut self, draw: Option<GiViewDraw>) {
        self.draw = draw;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }
}

impl RenderPass for GiDebugViewPass {
    fn id(&self) -> &'static str {
        "gi_debug_view"
    }

    fn label(&self) -> &'static str {
        "表面缓存 GI 调试视图"
    }

    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::AfterPostLdr
    }

    fn order(&self) -> i32 {
        GI_DEBUG_VIEW_ORDER
    }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        if let Some(view) = &self.draw {
            view.record(ctx.device, ctx.cb);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gi_debug_view_pass_targets_after_post_ldr_at_order_100() {
        let pass = GiDebugViewPass::default();
        assert_eq!(pass.id(), "gi_debug_view");
        assert_eq!(pass.event(), RenderPassEvent::AfterPostLdr);
        assert_eq!(pass.order(), 100);
        assert!(!pass.has_draw());
    }
}
