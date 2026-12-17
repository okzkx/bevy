//! 炫技与自然效果统一拔插接口（[`VisualEffect`]）。
//!
//! 任何步骤 16 自然效果或实验性风格化特效只需在独立文件里实现本 trait 并向
//! [`super::EffectRegistry`] 注册一行，即可自动跟随窗口缩放、着色器热重载、整帧挂点录制与
//! 退出反序拆除，无需修改骨架与皮肤主链代码。

use ash::vk;

use crate::common::error::Result;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::pipeline_reloader::PipelineReloader;

use super::effect_frame_view::EffectFrameView;
use super::effect_slot::EffectSlot;

/// 单件可拔插视觉效果（「衣服」）的最小接口契约。
pub trait VisualEffect: Send + Sync {
    /// 全局唯一稳定标识（ASCII 蛇形名，如 `"volumetric_fog"` / `"cloud_dome_2d"`）。
    fn id(&self) -> &'static str;

    /// 供调试面板与日志展示的中文名称（如 `"体积雾与大气透视"`）。
    fn label(&self) -> &'static str;

    /// 声明挂入整帧主链的哪一个标准穿衣挂点。
    fn slot(&self) -> EffectSlot;

    /// 当前效果是否启用；关闭时主链零录制、零屏障。
    fn is_enabled(&self) -> bool {
        true
    }

    /// 切换启停状态（支持调试面板或远程接口单件开关）。
    fn set_enabled(&mut self, _enabled: bool) {}

    /// 窗口缩放重建回调（调用方已完成唯一一次 `device_wait_idle`）；不依赖分辨率的效果可不覆写。
    fn resize_idle(&mut self, _ctx: &Context, _extent: vk::Extent2D) -> Result<()> {
        Ok(())
    }

    /// 着色器热重载重建回调（调用方已完成唯一一次 `device_wait_idle`）；无自定义管线可不覆写。
    fn reload_pipelines_idle(&mut self, _reloader: &mut PipelineReloader<'_>) -> Result<()> {
        Ok(())
    }

    /// 在指定 [`EffectSlot`] 边界录制本效果的 GPU 命令（必须保持离开时的目标布局与进入时一致，
    /// 或明确满足挂点契约，不得留下未同步写入或悬空动态渲染状态）。
    fn record(&self, view: &EffectFrameView<'_>);
}
