//! 环境光照烘焙独立执行通道（[`IblBakePass`]）：挂在 `RenderPassEvent::PreCompute`，
//! 脏帧执行天空捕获、SH 投影归约、GlobalProbe 与 GGX 预滤波，并精准打点 `TimestampPoint::IblCapture`。

use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};
use ash_render_core::stats::gpu_timer::TimestampPoint;

use super::bake_draw::IblBakeDraw;

/// IBL 烘焙在 `PreCompute` 注入点的排序值（排在同注入点其余特性与扩展之前）。
const IBL_BAKE_ORDER: i32 = 100;

/// IBL 脏帧烘焙通道（由 [`super::super::IblFeature`] 持有并在每帧 `prepare` 中刷新）。
#[derive(Default)]
pub struct IblBakePass {
    draw: Option<IblBakeDraw>,
}

impl IblBakePass {
    pub(crate) fn set_draw(&mut self, draw: Option<IblBakeDraw>) {
        self.draw = draw;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }
}

impl RenderPass for IblBakePass {
    fn id(&self) -> &'static str {
        "ibl_bake"
    }

    fn label(&self) -> &'static str {
        "环境光照烘焙（IBL）"
    }

    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::PreCompute
    }

    fn order(&self) -> i32 {
        IBL_BAKE_ORDER
    }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        if let Some(draw) = &self.draw {
            draw.record(ctx.device, ctx.cb);
        }
        ctx.mark_timestamp(TimestampPoint::IblCapture);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ibl_bake_pass_targets_pre_compute_at_order_100() {
        let pass = IblBakePass::default();
        assert_eq!(pass.id(), "ibl_bake");
        assert_eq!(pass.event(), RenderPassEvent::PreCompute);
        assert_eq!(pass.order(), 100);
        assert!(!pass.has_draw());
    }
}
