//! 级联阴影深度光栅化通道（[`ShadowDepthPass`]）：挂在 `RenderPassEvent::ShadowDepth`，
//! 负责 5 层阴影深度数组的首次布局初始化与脏级联光栅化，并精准落点 `ShadowC0..Shadow`。

use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};
use ash_render_core::stats::gpu_timer::TimestampPoint;

use super::scheduler::ShadowDepthDraw;

/// 阴影深度渲染在 `ShadowDepth` 注入点的排序值。
const SHADOW_DEPTH_ORDER: i32 = 100;

/// 级联阴影深度渲染通道（由 [`super::super::ShadowFeature`] 持有并在每帧 `prepare` 中刷新）。
#[derive(Default)]
pub struct ShadowDepthPass {
    draw: Option<ShadowDepthDraw>,
}

impl ShadowDepthPass {
    pub(crate) fn set_draw(&mut self, draw: Option<ShadowDepthDraw>) {
        self.draw = draw;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }
}

impl RenderPass for ShadowDepthPass {
    fn id(&self) -> &'static str {
        "shadow_depth"
    }

    fn label(&self) -> &'static str {
        "级联阴影深度（CSM）"
    }

    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::ShadowDepth
    }

    fn order(&self) -> i32 {
        SHADOW_DEPTH_ORDER
    }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        if let Some(draw) = &self.draw {
            draw.record_depth(ctx.device, ctx.cb, ctx.frame_mark());
        }
        ctx.ensure_timestamp_reached(TimestampPoint::Shadow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_depth_pass_targets_shadow_depth_at_order_100() {
        let pass = ShadowDepthPass::default();
        assert_eq!(pass.id(), "shadow_depth");
        assert_eq!(pass.event(), RenderPassEvent::ShadowDepth);
        assert_eq!(pass.order(), 100);
        assert!(!pass.has_draw());
    }
}
