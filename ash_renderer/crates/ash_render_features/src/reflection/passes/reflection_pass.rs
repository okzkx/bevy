//! 屏幕空间反射独立执行通道（[`ReflectionPass`]）：挂在 `RenderPassEvent::AfterComposite`，
//! 消费当帧 `ReflectionFrameDraw` 轻句柄完成拷贝、步进、解析与 HDR 合成并打点 `TimestampPoint::Ssr`。

use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};
use ash_render_core::stats::gpu_timer::TimestampPoint;

use super::frame_draw::ReflectionFrameDraw;

/// SSR 在 `AfterComposite` 注入点的排序值（特性核心反射最先运行）。
const SSR_PASS_ORDER: i32 = 100;

/// 屏幕空间反射单帧录制通道（由 [`super::super::ReflectionFeature`] 持有并每帧刷新）。
#[derive(Default)]
pub struct ReflectionPass {
    draw: Option<ReflectionFrameDraw>,
}

impl ReflectionPass {
    pub(crate) fn set_draw(&mut self, draw: Option<ReflectionFrameDraw>) {
        self.draw = draw;
    }

    #[must_use]
    pub(crate) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }
}

impl RenderPass for ReflectionPass {
    fn id(&self) -> &'static str {
        "reflection_ssr"
    }

    fn label(&self) -> &'static str {
        "屏幕空间反射（SSR）"
    }

    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::AfterComposite
    }

    fn order(&self) -> i32 {
        SSR_PASS_ORDER
    }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        if let Some(draw) = &self.draw {
            draw.record(ctx.device, ctx.cb);
        }
        ctx.mark_timestamp(TimestampPoint::Ssr);
    }
}
