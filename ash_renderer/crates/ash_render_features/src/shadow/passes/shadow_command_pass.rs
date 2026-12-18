//! 级联阴影间接命令组装通道（[`ShadowCommandPass`]）：挂在 `RenderPassEvent::AfterVisibility`，
//! 消费基础可见性写完的 LOD 环与实例表组装脏级联间接绘制命令，并精准打点 `TimestampPoint::ShadowBuildEnd`。

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};
use ash_render_core::stats::gpu_timer::TimestampPoint;

use super::cull_build::ShadowBuildDraw;

/// 阴影命令组装在 `AfterVisibility` 注入点的排序值。
const SHADOW_COMMAND_ORDER: i32 = 100;

/// 级联阴影命令组装通道（由 [`super::super::ShadowFeature`] 持有并在每帧 `prepare` 中刷新）。
#[derive(Default)]
pub struct ShadowCommandPass {
    draw: Option<(ShadowBuildDraw, DescSet, DescSet)>,
}

impl ShadowCommandPass {
    pub(crate) fn set_draw(&mut self, draw: Option<(ShadowBuildDraw, DescSet, DescSet)>) {
        self.draw = draw;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }
}

impl RenderPass for ShadowCommandPass {
    fn id(&self) -> &'static str {
        "shadow_build"
    }

    fn label(&self) -> &'static str {
        "阴影间接命令组装"
    }

    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::AfterVisibility
    }

    fn order(&self) -> i32 {
        SHADOW_COMMAND_ORDER
    }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        if let Some((build, instance_set, shadow_set)) = &self.draw {
            build.record(ctx.device, ctx.cb, *instance_set, *shadow_set);
        }
        ctx.mark_timestamp(TimestampPoint::ShadowBuildEnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_command_pass_targets_after_visibility_at_order_100() {
        let pass = ShadowCommandPass::default();
        assert_eq!(pass.id(), "shadow_build");
        assert_eq!(pass.event(), RenderPassEvent::AfterVisibility);
        assert_eq!(pass.order(), 100);
        assert!(!pass.has_draw());
    }
}
