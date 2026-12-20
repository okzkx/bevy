//! 独立渲染功能管家接口（[`RenderFeature`]）及全生命周期上下文。
//!
//! 对应 Unity URP 的 `ScriptableRendererFeature`：长期持有管线、私有目标与跨帧状态，
//! 统一接管创建、设置同步、每帧备料（向 [`RenderPassQueue`] 投递 0~N 个通道）、提交后回执、
//! 窗口缩放重建与着色器热重载，退出时随宿主严格按“先扩展后特性”反序析构。

use std::any::Any;

use ash::vk;
use bevy::prelude::World;

use crate::error::{Result, VulkanError};
use crate::core::binding::set_layout::SetLayouts;
use crate::core::binding::shader_library::ShaderLibrary;
use crate::core::device::context::Context;
use crate::core::device::transfer::Uploader;
use crate::core::pipeline::pipeline_reloader::PipelineReloader;
use crate::stats::frame_trace::FrameTrace;
use crate::stats::prepared::SegmentOutcome;

use super::feature_tier::FeatureTier;
use super::frame_blackboard::FrameBlackboard;
use super::render_pass::{RenderPass, RenderPassQueue};

/// 创建独立功能包时提供的统一初始化上下文（类比 URP `Create`）。
pub struct FeatureCreateCtx<'a> {
    pub ctx: &'a Context,
    pub set_layouts: &'a SetLayouts,
    pub shaders: &'a ShaderLibrary,
    pub uploader: &'a mut Uploader,
    pub extent: vk::Extent2D,
    pub ray_tracing_available: bool,
}

/// 窗口缩放重建上下文（调用方已完成唯一一次 `device_wait_idle`）。
pub struct FeatureResizeCtx<'a> {
    ctx: Option<&'a Context>,
    pub extent: vk::Extent2D,
    pub depth_images: &'a [vk::Image],
    pub depth_views: &'a [vk::ImageView],
}

impl<'a> FeatureResizeCtx<'a> {
    /// 生产构造：提供已排空的 Vulkan 设备上下文与新分辨率深度附件。
    #[must_use]
    pub fn new(
        ctx: &'a Context,
        extent: vk::Extent2D,
        depth_images: &'a [vk::Image],
        depth_views: &'a [vk::ImageView],
    ) -> Self {
        Self {
            ctx: Some(ctx),
            extent,
            depth_images,
            depth_views,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn for_headless_test(extent: vk::Extent2D) -> Self {
        Self {
            ctx: None,
            extent,
            depth_images: &[],
            depth_views: &[],
        }
    }

    /// 获取 Vulkan 设备上下文（生产环境恒为 `Ok`）。
    ///
    /// # Errors
    /// 无显卡纯测试上下文下返回初始化错误。
    pub fn device_ctx(&self) -> Result<&'a Context> {
        self.ctx
            .ok_or_else(|| VulkanError::Init("FeatureResizeCtx 缺少 Vulkan Context".to_owned()))
    }
}

/// 每帧 `prepare` 阶段传给 [`RenderFeature::prepare`] 的上下文。
pub struct FeaturePrepareCtx<'a> {
    ctx: Option<&'a Context>,
    pub blackboard: &'a mut FrameBlackboard,
}

impl<'a> FeaturePrepareCtx<'a> {
    /// 生产构造：绑定当前设备上下文与可变帧资源板。
    #[must_use]
    pub fn new(ctx: &'a Context, blackboard: &'a mut FrameBlackboard) -> Self {
        Self {
            ctx: Some(ctx),
            blackboard,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn for_headless_test(blackboard: &'a mut FrameBlackboard) -> Self {
        Self {
            ctx: None,
            blackboard,
        }
    }

    /// 获取 Vulkan 设备上下文（仅需懒重建 GPU 目标的通道调用，生产环境恒为 `Ok`）。
    ///
    /// # Errors
    /// 无显卡纯测试上下文下返回初始化错误。
    pub fn device_ctx(&self) -> Result<&'a Context> {
        self.ctx
            .ok_or_else(|| VulkanError::Init("FeaturePrepareCtx 缺少 Vulkan Context".to_owned()))
    }

    /// 当前在飞帧槽下标。
    #[must_use]
    pub fn slot(&self) -> usize {
        self.blackboard.timing.slot
    }

    /// 当前渲染分辨率。
    pub fn extent(&self) -> vk::Extent2D {
        self.blackboard.timing.extent
    }
}

/// `prepare` 返回的本帧运行结论（用于自动汇总到 `FrameTrace`，不参与渲染决策）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeaturePrepareOutcome {
    /// 本帧正常入队并执行（若实际入队 0 个通道，宿主自动折算为 `AutoSkipped("无活跃通道")`）。
    Active,
    /// 本帧正常执行且带简短说明（如 `"脏帧烘焙"` / `"缓存命中"`）。
    ActiveNote(&'static str),
    /// 由功能内部设置开关关闭（如 `SsaoSettings.enabled == false`，特性层仍须发布兜底绑定集）。
    Disabled(&'static str),
    /// 本帧按场景/模式/静态冻结条件自动跳过。
    AutoSkipped(&'static str),
    /// 依赖硬件能力或前置资源未就绪。
    NotReady(&'static str),
}

impl FeaturePrepareOutcome {
    /// 从既有功能调度自报结果无损转换为独立通道备料结论。
    #[must_use]
    pub fn from_segment_outcome(outcome: SegmentOutcome) -> Self {
        match outcome {
            SegmentOutcome::Recorded => Self::Active,
            SegmentOutcome::RecordedNote(note) => Self::ActiveNote(note),
            SegmentOutcome::Disabled(reason) => Self::Disabled(reason),
            SegmentOutcome::AutoSkipped(reason) => Self::AutoSkipped(reason),
            SegmentOutcome::NotReady(reason) => Self::NotReady(reason),
            SegmentOutcome::Unknown(reason) => Self::AutoSkipped(reason),
        }
    }

    /// 转换为通用段追踪结论（结合实际入队通道数兜底，杜绝“零通道却报录制”失真）。
    #[must_use]
    pub fn to_segment_outcome(self, enqueued_passes: usize) -> SegmentOutcome {
        match self {
            Self::Active if enqueued_passes > 0 => SegmentOutcome::Recorded,
            Self::Active => SegmentOutcome::AutoSkipped("无活跃通道"),
            Self::ActiveNote(note) if enqueued_passes > 0 => SegmentOutcome::RecordedNote(note),
            Self::ActiveNote(note) => SegmentOutcome::AutoSkipped(note),
            Self::Disabled(reason) => SegmentOutcome::Disabled(reason),
            Self::AutoSkipped(reason) => SegmentOutcome::AutoSkipped(reason),
            Self::NotReady(reason) => SegmentOutcome::NotReady(reason),
        }
    }
}

/// 独立渲染功能大管家契约（类比 URP `ScriptableRendererFeature`）。
pub trait RenderFeature: Send + Sync + 'static {
    /// 全局唯一稳定标识（ASCII 蛇形名，如 `"ssao"`、`"reflection"`、`"volumetric_fog"`）。
    fn id(&self) -> &'static str;

    /// 供调试总览与日志展示的中文名称。
    fn label(&self) -> &'static str;

    /// 所属层级：`Feature` 核心常驻不可卸载/整包关闭，`Extension` 可随时拔插与总开关归零。
    fn tier(&self) -> FeatureTier;

    /// 支持类型安全只读向下转型（供各功能包 `port` 控制面、诊断回读与 UI 只读快照查询）。
    fn as_any(&self) -> &dyn Any;

    /// 支持类型安全可变向下转型。
    fn as_any_mut(&mut self) -> &mut dyn Any;

    /// 当前是否处于整包启用态；`FeatureTier::Feature` 恒为 `true`，托管器会拦截对其的整包关闭调用。
    fn is_enabled(&self) -> bool {
        true
    }

    /// 仅对 `FeatureTier::Extension` 生效的单件启停开关（`Feature` 禁止整包关闭，保持默认空实现即可）。
    fn set_enabled(&mut self, _enabled: bool) {}

    /// 每帧开始前从 Bevy `World` 同步本功能的纯数据 `*Settings` 资源。
    ///
    /// 新建扩展只需在此 `world.get_resource::<MySettings>()`，无需修改任何基础层或驱动参数束。
    fn extract_settings(&mut self, _world: &mut World) {}

    /// 帧结束后可选将内部自适应更新的配置回写到 Bevy `World`（如 GI 自适应体素规格）。
    fn flush_world_updates(&mut self, _world: &mut World) {}

    /// 每帧入口回调（早于 `fatal_pending` 判定，用于清除未提交帧的跨帧资格）。
    fn on_frame_begin(&mut self) {}

    /// 整场景卸载时的缓存复位回调（驱动层在 `SceneResetEpoch` 推进时统一触发，防旧场残影与光影串味）。
    fn on_scene_unloaded(&mut self) {}

    /// 当前帧槽 fence 等待完成后的回调（供安全收割该槽上一轮异步 GPU 回读统计）。
    fn on_slot_ready(&mut self, _slot: usize) -> Result<()> {
        Ok(())
    }

    /// 是否要求基础层光追 TLAS 为 MASK 材质启用 alpha test（默认 `false`）。
    fn wants_rt_mask_alpha_test(&self) -> bool {
        false
    }

    /// 窗口缩放重建回调（调用方已完成唯一一次 `device_wait_idle`）。
    fn resize_idle(&mut self, _rc: &FeatureResizeCtx<'_>) -> Result<()> {
        Ok(())
    }

    /// 着色器热重载管线重建回调（调用方已完成唯一一次 `device_wait_idle`）。
    fn reload_pipelines_idle(&mut self, _reloader: &mut PipelineReloader<'_>) -> Result<()> {
        Ok(())
    }

    /// 每帧 CPU 备料与投递通道（类比 URP `AddRenderPasses` + `OnCameraSetup`）：
    /// 读取黑板并写本槽私有 UBO、向黑板发布标准产出或兜底绑定集，再往 `queue` 推入 0~N 个通道。
    fn prepare(
        &mut self,
        ctx: &mut FeaturePrepareCtx<'_>,
        queue: &mut RenderPassQueue,
    ) -> Result<FeaturePrepareOutcome>;

    /// 根据本帧 `prepare` 推入 `RenderPassQueue` 的本地索引返回对应通道只读引用（热路径零分配）。
    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass>;

    /// 整帧命令缓冲 `queue_submit` 成功后由宿主统一回调，供时域历史翻转、槽新鲜度发布或收敛推进。
    fn on_submitted(&mut self, _slot: usize) {}

    /// 可选：特性功能包将自身负责的静态 `FrameTrace` 阶段行写入追踪账本（扩展层默认留空）。
    fn write_segment_trace(&self, _trace: &mut FrameTrace) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_outcome_maps_active_with_zero_passes_to_auto_skipped() {
        assert_eq!(
            FeaturePrepareOutcome::Active.to_segment_outcome(2),
            SegmentOutcome::Recorded
        );
        assert_eq!(
            FeaturePrepareOutcome::Active.to_segment_outcome(0),
            SegmentOutcome::AutoSkipped("无活跃通道")
        );
        assert_eq!(
            FeaturePrepareOutcome::ActiveNote("脏帧").to_segment_outcome(1),
            SegmentOutcome::RecordedNote("脏帧")
        );
        assert_eq!(
            FeaturePrepareOutcome::ActiveNote("脏帧").to_segment_outcome(0),
            SegmentOutcome::AutoSkipped("脏帧")
        );
        assert_eq!(
            FeaturePrepareOutcome::Disabled("关").to_segment_outcome(0),
            SegmentOutcome::Disabled("关")
        );
        assert_eq!(
            FeaturePrepareOutcome::NotReady("缺光追").to_segment_outcome(0),
            SegmentOutcome::NotReady("缺光追")
        );
    }
}
