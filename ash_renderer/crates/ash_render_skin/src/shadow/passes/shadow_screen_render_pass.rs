//! 全屏屏幕阴影遮罩通道（[`ShadowScreenRenderPass`]）：挂在 `RenderPassEvent::PreLighting`，
//! 排在 GI（100）与 SSAO（200）之后执行 CSM/RT 阴影求值与可选双边去噪，并精准打点 `TimestampPoint::ShadowEval`。

use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};
use ash_render_core::stats::gpu_timer::TimestampPoint;

use super::screen_shadow::ScreenShadowDraw;

/// 屏幕阴影遮罩在 `PreLighting` 注入点的排序值（紧随 GI=100、SSAO=200）。
const SHADOW_SCREEN_ORDER: i32 = 300;

/// 全屏屏幕阴影遮罩通道（由 [`super::super::ShadowFeature`] 持有并在每帧 `prepare` 中刷新）。
#[derive(Default)]
pub struct ShadowScreenRenderPass {
    draw: Option<ScreenShadowDraw>,
}

impl ShadowScreenRenderPass {
    pub(crate) fn set_draw(&mut self, draw: Option<ScreenShadowDraw>) {
        self.draw = draw;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }
}

impl RenderPass for ShadowScreenRenderPass {
    fn id(&self) -> &'static str {
        "shadow_screen"
    }

    fn label(&self) -> &'static str {
        "屏幕阴影遮罩（ScreenShadow）"
    }

    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::PreLighting
    }

    fn order(&self) -> i32 {
        SHADOW_SCREEN_ORDER
    }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        // 若前序 SSAO 跳过未入队，先推进游标过 Ssao，确保屏幕阴影耗时准确归因到 ShadowEval。
        ctx.ensure_timestamp_reached(TimestampPoint::Ssao);
        if let Some(draw) = &self.draw {
            draw.record(ctx.device, ctx.cb);
        }
        ctx.mark_timestamp(TimestampPoint::ShadowEval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_screen_pass_targets_pre_lighting_at_order_300() {
        let pass = ShadowScreenRenderPass::default();
        assert_eq!(pass.id(), "shadow_screen");
        assert_eq!(pass.event(), RenderPassEvent::PreLighting);
        assert_eq!(pass.order(), 300);
        assert!(!pass.has_draw());
    }
}
