//! 屏幕空间环境光遮蔽独立执行通道（[`SsaoPass`]）：挂在 `RenderPassEvent::PreLighting`，
//! 消费当帧 `SsaoFrameDraw` 轻句柄录制半分辨率采样与深度感知双边上采样，并精准打点 `TimestampPoint::Ssao`。

use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};
use ash_render_core::stats::gpu_timer::TimestampPoint;

use super::frame_draw::SsaoFrameDraw;

/// SSAO 在 `PreLighting` 注入点的排序值（排在 GI=100 之后、ScreenShadow=300 之前）。
const SSAO_PASS_ORDER: i32 = 200;

/// SSAO 单帧录制通道（由 [`super::super::SsaoFeature`] 持有并在每帧 `prepare` 中刷新）。
#[derive(Default)]
pub struct SsaoPass {
    draw: Option<SsaoFrameDraw>,
}

impl SsaoPass {
    pub(crate) fn set_draw(&mut self, draw: Option<SsaoFrameDraw>) {
        self.draw = draw;
    }

    #[must_use]
    pub(crate) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }
}

impl RenderPass for SsaoPass {
    fn id(&self) -> &'static str {
        "ssao_main"
    }

    fn label(&self) -> &'static str {
        "环境光遮蔽（SSAO）"
    }

    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::PreLighting
    }

    fn order(&self) -> i32 {
        SSAO_PASS_ORDER
    }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        // 若前序 GI 跳过，先推进游标过 SurfaceCache，避免 SSAO 耗时被误计到 GI 段。
        ctx.ensure_timestamp_reached(TimestampPoint::SurfaceCache);
        if let Some(draw) = &self.draw {
            draw.record(ctx.device, ctx.cb);
        }
        ctx.mark_timestamp(TimestampPoint::Ssao);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssao_pass_targets_pre_lighting_at_order_200() {
        let pass = SsaoPass::default();
        assert_eq!(pass.id(), "ssao_main");
        assert_eq!(pass.event(), RenderPassEvent::PreLighting);
        assert_eq!(pass.order(), 200);
        assert!(!pass.has_draw());
    }
}
