//! 骨架与皮肤向衣服层暴露的精简帧级只读上下文（[`EffectFrameView`]）。
//!
//! 衣服效果只能通过本视图消费本帧标准资源与附件句柄，绝不直接触碰核心功能包的私有状态或内部表结构。

use ash::{vk, Device};

use crate::render::core::binding::set_layout::DescSet;
use crate::render::resident::render_mode::RenderMode;

/// 单帧录制期间传给 [`super::VisualEffect::record`] 的只读上下文视图。
pub struct EffectFrameView<'a> {
    /// Vulkan 逻辑设备句柄（供录制命令、屏障与 push constants）。
    pub device: &'a Device,
    /// 当前帧槽已处于录制态的主命令缓冲。
    pub cb: vk::CommandBuffer,
    /// 当前在飞帧槽下标（`0..MAX_FRAMES_IN_FLIGHT`）。
    pub slot: usize,
    /// 当前渲染分辨率（与交换链/G-buffer 同尺寸）。
    pub extent: vk::Extent2D,
    /// 通用绑定集（只读消费：每帧 UBO、Bindless 贴图、实例表、G-buffer、阴影、分簇光源、IBL、可选光追场景）。
    pub frame_uniform_set: DescSet,
    pub bindless_set: DescSet,
    pub instance_set: DescSet,
    pub gbuffer_sampled_set: DescSet,
    pub shadow_set: DescSet,
    pub cluster_set: DescSet,
    pub ibl_set: DescSet,
    pub ray_scene_set: Option<DescSet>,
    /// 本帧核心渲染目标句柄（衣服按所在挂点约定读写对应目标并自行维持进入/退出布局一致）。
    pub hdr_image: vk::Image,
    pub hdr_view: vk::ImageView,
    pub ldr_image: vk::Image,
    pub ldr_view: vk::ImageView,
    pub swapchain_image: vk::Image,
    pub swapchain_view: vk::ImageView,
    pub depth_image: vk::Image,
    pub depth_view: vk::ImageView,
    /// 当前显示着色调试模式（非 Lambert 调试视图下，氛围效果可按需自动跳过）。
    pub render_mode: RenderMode,
    /// 累计运行时间（秒）与本帧步长（秒），供云/雾/雨雪动画驱动。
    pub time_secs: f32,
    pub dt_secs: f32,
}
