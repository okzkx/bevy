//! draw_frame 的参数束：按特性分子束声明本系统要取用的资源，编排逻辑在
//! [`super::draw_frame`]。束只声明"系统要什么资源"，不含帧逻辑；帧槽 UBO/环写入与
//! dispatch 都在 `super::prepare` 的各族单元里完成。

use bevy::{ecs::system::SystemParam, prelude::*, window::WindowResized};

use super::prepare::{
    ClusterInput, FrustumCullInput, GiFrameLocal, GiInput, IndirectInput, LodInput, OcclusionGate,
    OcclusionInput, OverlayInput, PostInput, RayTracingFrameLocal, ReflectionInput, ShadowInput,
    SsaoFrameLocal, SsaoInput, TransparentInput,
};
use crate::{
    driver::{diagnostics::FrameLogs, resize::ResizeGate, view::SceneInput},
    render::{
        BindlessTextureTable, Context, FramePool, FrameTrace, FrameUniformTable, GpuTimer,
        PerfLedger, RayScene, RayTracingPipelines, RayTracingSettings, RayTracingTargets,
        ReflectionTargets, SsaoTargets, Swapchain, Uploader,
    },
    scene::GapSnapshot,
};

/// 帧共享的设备、帧槽、描述符表与上传通道取用束。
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

/// GPU 时戳与 CPU 帧样本账的取用束。
#[derive(SystemParam)]
pub(super) struct FrameTimingInput<'w> {
    pub(crate) timer: ResMut<'w, GpuTimer>,
    pub(crate) perf: ResMut<'w, PerfLedger>,
}

/// 求交器取用束：资源只在 光线求交支持且初始化链插入时存在，其余情况按 None 跳过整段。
#[derive(SystemParam)]
pub(in crate::driver) struct RayTracingInput<'w> {
    /// 求交器宿主入口（BLAS 注册表 + 每帧 TLAS）。
    pub(crate) ray: Option<ResMut<'w, RayScene>>,
    /// 光线求交总开关（BRP ray_tracing_set 写；init 恒插入）。
    pub(crate) settings: Option<Res<'w, RayTracingSettings>>,
    /// 调试图 + 统计 + 光线求交描述符集（resize 级）。
    pub(crate) targets: Option<ResMut<'w, RayTracingTargets>>,
    /// 两条光线求交 compute 管线。
    pub(crate) pipelines: Option<Res<'w, RayTracingPipelines>>,
}

/// draw_frame 的参数束：按特性分子束，系统签名只剩本束 + 主线程标记。
#[derive(SystemParam)]
pub(crate) struct FrameInput<'w, 's> {
    pub(in crate::driver::render_loop) gpu: FrameGpuInput<'w, 's>,
    pub(in crate::driver::render_loop) timing: FrameTimingInput<'w>,
    /// 全局管线逐段追踪：只读展示，不参与控制（overlay 管线总览与 BRP 读数用）。
    pub(in crate::driver::render_loop) frame_trace: ResMut<'w, FrameTrace>,
    pub(in crate::driver::render_loop) scene: SceneInput<'w, 's>,
    pub(in crate::driver::render_loop) frustum_cull: FrustumCullInput<'w>,
    pub(in crate::driver::render_loop) indirect: IndirectInput<'w>,
    pub(in crate::driver::render_loop) occlusion: OcclusionInput<'w>,
    pub(in crate::driver::render_loop) lod: LodInput<'w>,
    pub(in crate::driver::render_loop) shadow: ShadowInput<'w>,
    pub(in crate::driver::render_loop) post: PostInput<'w>,
    pub(in crate::driver::render_loop) cluster: ClusterInput<'w>,
    pub(in crate::driver::render_loop) transparent: TransparentInput<'w>,
    /// GPU 缺口快照：帧起在 fence 保护内读缺口标记环的结果，驻留管理器 tick（Last，帧
    /// 提交后）与 BRP census 经此消费，不直读环。
    pub(in crate::driver::render_loop) gap_snapshot: ResMut<'w, GapSnapshot>,
    pub(in crate::driver::render_loop) overlay: OverlayInput<'w, 's>,
    pub(in crate::driver::render_loop) gate: Local<'s, ResizeGate>,
    pub(in crate::driver::render_loop) logs: Local<'s, FrameLogs>,
    pub(in crate::driver::render_loop) occlusion_gate: Local<'s, OcclusionGate>,
    /// 求交器：光线求交资源族 + 总开关；设备不支持时 ray/targets/pipelines 全缺席。
    pub(in crate::driver::render_loop) ray_tracing: RayTracingInput<'w>,
    pub(in crate::driver::render_loop) ray_tracing_local: Local<'s, RayTracingFrameLocal>,
    /// 表面缓存：设置 + 常驻表 + 六条管线。
    pub(in crate::driver::render_loop) gi: GiInput<'w>,
    pub(in crate::driver::render_loop) gi_local: Local<'s, GiFrameLocal>,
    /// 环境光遮蔽：半/全分辨率 AO 目标与关档 dummy（resize 级）。
    pub(in crate::driver::render_loop) ssao_targets: ResMut<'w, SsaoTargets>,
    /// 环境光遮蔽：设置 + 两条 compute 管线。
    pub(in crate::driver::render_loop) ssao: SsaoInput<'w>,
    /// SSAO 的帧号（IGN 旋转的扰动源，不做时域累积）。
    pub(in crate::driver::render_loop) ssao_local: Local<'s, SsaoFrameLocal>,
    /// 屏幕空间反射：HDR 拷贝与半分辨率反射图（resize 级）。
    pub(in crate::driver::render_loop) reflection_targets: ResMut<'w, ReflectionTargets>,
    /// 屏幕空间反射：设置 + 三条管线。
    pub(in crate::driver::render_loop) reflection: ReflectionInput<'w>,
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
