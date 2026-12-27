//! `draw_frame` 的参数束：按三层架构与借用生命周期分层组织，彻底消除中间转发结构体。
//!
//! 顶层 [`FrameInput`] 只分三块：
//! - [`FrameCoreInput`]（渲染底座、观测计时、场景资产、基础着色与后处理、外围与托管器、帧内 scratch）；
//! - [`RayTracingInput`] 与 [`TransparentInput`]（独立同级字段，使两者的录制束可长寿借用其 GPU 包而不阻塞 `&mut FrameCoreInput`）。

use bevy::{ecs::system::SystemParam, prelude::*, window::WindowResized};

use super::prepare::{
    ClusterInput, DebugDrawInput, EmissiveGizmoCache, OverlayInput, PostInput, TransparentInput,
    VisibilityInput,
};
use crate::{
    driver::{
        diagnostics::FrameLogs,
        resize::ResizeGate,
        view::{SceneAabbCache, SceneInput},
    },
    render::{
        debug_draw_prep::DebugLineVertex, BindlessTextureTable, Context, CoreRenderPacksBorrow,
        FramePool, FrameTrace, FrameUniformTable, GpuTimer, PerfLedger, RayTracingGpu,
        RayTracingSettings, RenderFeatureHost, Swapchain, Uploader,
    },
    scene::GapSnapshot,
};

/// 渲染底座共享的设备、帧槽、描述符表与上传通道取用束。
#[derive(SystemParam)]
pub(in crate::driver) struct FrameGpuInput<'w, 's> {
    pub(in crate::driver) ctx: Res<'w, Context>,
    pub(in crate::driver) swapchain: ResMut<'w, Swapchain>,
    pub(in crate::driver) frames: ResMut<'w, FramePool>,
    pub(in crate::driver) tables: ResMut<'w, BindlessTextureTable>,
    pub(in crate::driver) frame_uniform_table: ResMut<'w, FrameUniformTable>,
    pub(in crate::driver) resized: MessageReader<'w, 's, WindowResized>,
    /// 普通帧只读票号，overlay 在场时还会提交图集上传。
    pub(in crate::driver) uploader: ResMut<'w, Uploader>,
}

/// GPU 时戳、CPU 帧样本账与逐段追踪的横切观测取用束。
#[derive(SystemParam)]
pub(super) struct FrameTimingInput<'w> {
    pub(crate) timer: ResMut<'w, GpuTimer>,
    pub(crate) perf: ResMut<'w, PerfLedger>,
    /// 全局管线逐段追踪：只读展示，不参与控制（overlay 管线总览与 BRP 读数用）。
    pub(crate) frame_trace: ResMut<'w, FrameTrace>,
}

/// 基础延迟着色分簇与零拷贝后处理呈现出口取用束（全部独立特性包均由 `RenderFeatureHost` 托管）。
#[derive(SystemParam)]
pub(super) struct BaseShadingInputs<'w, 's> {
    pub(super) cluster: ClusterInput<'w, 's>,
    pub(super) post: PostInput<'w>,
}

/// 可见性基础、末段调试工具壳（Overlay / DebugDraw）、缺口快照与独立通道托管器取用束。
#[derive(SystemParam)]
pub(super) struct AuxFeatureInputs<'w, 's> {
    pub(super) visibility: VisibilityInput<'w>,
    pub(super) overlay: OverlayInput<'w, 's>,
    pub(super) debug_draw: DebugDrawInput<'w, 's>,
    /// GPU 缺口快照：帧起在 fence 保护内读缺口标记环的结果，供驻留管理器与 BRP 消费。
    pub(super) gap_snapshot: ResMut<'w, GapSnapshot>,
    /// 独立渲染通道托管器（承载特性与扩展层 Feature Pass，随唯一 resize 同步重建并在 10 个注入点派发）。
    pub(super) feature_host: ResMut<'w, RenderFeatureHost>,
}

/// 帧循环复用的系统级 Local 状态与零堆分配 scratch 缓冲。
#[derive(SystemParam)]
pub(super) struct FrameScratch<'s> {
    pub(super) gate: Local<'s, ResizeGate>,
    pub(super) logs: Local<'s, FrameLogs>,
    /// 场景世界 AABB 缓存（静态帧零遍历，实例表脏时重算）。
    pub(super) scene_aabb_cache: Local<'s, SceneAabbCache>,
    /// 在场环写入复用的字节 scratch 缓冲（稳态每帧零堆分配）。
    pub(super) presence_scratch: Local<'s, Vec<u8>>,
    /// 缺口标记环读回与零填充复用的字节 scratch 缓冲（稳态每帧零堆分配）。
    pub(super) gap_scratch: Local<'s, Vec<u8>>,
    /// 3D 调试线框 CPU 顶点复用的 scratch 缓冲（稳态每帧零堆分配）。
    pub(super) debug_line_scratch: Local<'s, Vec<DebugLineVertex>>,
    /// 自发光面光源聚合缓存（静态帧零全量遍历）。
    pub(super) emissive_gizmo_cache: Local<'s, EmissiveGizmoCache>,
    /// 上次消费的场景卸载复位代数（推进时统一清空驱动缓存与后链/特性历史）。
    pub(super) last_scene_reset_epoch: Local<'s, u64>,
    /// 卸载后在新场景几何流式到齐前持续保持曝光复位，避免空场或半成品天空锁死室内场景首帧曝光。
    pub(super) exposure_reset_until_geometry: Local<'s, bool>,
    /// 卸载后等待新场景包围盒就绪时按室内/户外尺度自动同步默认曝光中灰（用户手设覆盖时跳过）。
    pub(super) exposure_key_auto_pending: Local<'s, bool>,
}

/// 求交器取用束：设置 + 可选自治 GPU 包（设备不支持时 `gpu` 缺席）。
#[derive(SystemParam)]
pub(in crate::driver) struct RayTracingInput<'w> {
    /// 光线求交总开关（BRP ray_tracing_set 写；由统一设置入口注册）。
    pub(crate) settings: Option<Res<'w, RayTracingSettings>>,
    /// 求交器自治 GPU 运行时包（含 RayScene + RaySceneSet + 懒分配 RayDebugTargets + 管线 + 跨帧状态机）。
    pub(crate) gpu: Option<ResMut<'w, RayTracingGpu>>,
}

/// `draw_frame` 四阶段直接共享的核心取用束（彻底取代原先重复倒手的 `FeaturePrepCtx` 与 `RecordCtx`）。
#[derive(SystemParam)]
pub(super) struct FrameCoreInput<'w, 's> {
    pub(super) gpu: FrameGpuInput<'w, 's>,
    pub(super) timing: FrameTimingInput<'w>,
    pub(super) scene: SceneInput<'w, 's>,
    pub(super) shading: BaseShadingInputs<'w, 's>,
    pub(super) aux: AuxFeatureInputs<'w, 's>,
    pub(super) scratch: FrameScratch<'s>,
}

/// `draw_frame` 顶层系统参数束：拆出长寿借用的 `ray_tracing` 与 `transparent`，其余全部收在 `core`。
#[derive(SystemParam)]
pub(crate) struct FrameInput<'w, 's> {
    pub(super) core: FrameCoreInput<'w, 's>,
    pub(super) ray_tracing: RayTracingInput<'w>,
    pub(super) transparent: TransparentInput<'w>,
}

impl<'w, 's> FrameInput<'w, 's> {
    /// 以统一视图借出全部核心 GPU 包与独立通道托管器，供窗口缩放重建统一驱动。
    pub(super) fn split_for_resize(
        &mut self,
    ) -> (
        &mut FrameGpuInput<'w, 's>,
        CoreRenderPacksBorrow<'_>,
        &mut RenderFeatureHost,
    ) {
        let gpu = &mut self.core.gpu;
        let packs = CoreRenderPacksBorrow {
            ray_tracing: self.ray_tracing.gpu.as_deref_mut(),
            visibility: &mut self.core.aux.visibility.gpu,
            gbuffer: &mut self.core.shading.post.gbuffer,
            lighting: &mut self.core.shading.cluster.gpu,
            transparent: &mut self.transparent.gpu,
            post: &mut self.core.shading.post.gpu,
            debug_draw: &mut self.core.aux.debug_draw.gpu,
            overlay: &mut self.core.aux.overlay.gpu,
        };
        (gpu, packs, &mut self.core.aux.feature_host)
    }
}

/// 本帧 compute 段的共享输入（备料单元的统一入参：槽位/上界/矩阵/在场行）。
pub(in crate::driver) struct PassFrame<'a> {
    pub(crate) slot: usize,
    /// 对象表已用槽上界（dispatch 线程数与标记环读写长度）。
    pub(crate) bound: u32,
    pub(crate) view_proj: Mat4,
    pub(crate) screen: [f32; 2],
    /// 在场行实例槽号（诊断读数逐行计数的范围）。
    pub(crate) live: &'a [u32],
}
