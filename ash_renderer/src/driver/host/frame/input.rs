//! draw_frame 的参数束：按特性分子束的声明与其写入方法。束只声明"系统要什么资源"，
//! 编排逻辑在 [`super::draw_frame`]；束上的方法只做本帧槽写入（`write_ubo`/`write_slot`
//! 族，调用时该槽 fence 已等过）。

use bevy::{ecs::system::SystemParam, prelude::*, window::WindowResized};

use crate::{
    render::{
        BindlessTextureTable, Context, FramePool, FrameTrace, FrameUniformTable, GpuTimer,
        PerfLedger, RayScene, RayTracingPipelines, RayTracingSettings, RayTracingTargets,
        ReflectionTargets, SsaoTargets, Swapchain, Uploader,
    },
    scene::GapSnapshot,
};

use super::cluster::ClusterInput;
use super::culling::{FrustumCullInput, OcclusionGate, OcclusionInput};
use super::frame_logs::FrameLogs;
use super::gi::{GiFrameLocal, GiInput};
use super::indirect::IndirectInput;
use super::lod::LodInput;
use super::overlay::OverlayInput;
use super::post::PostInput;
use super::ray_tracing::RayTracingFrameLocal;
use super::reflection::ReflectionInput;
use super::resize_gate::ResizeGate;
use super::scene::SceneInput;
use super::shadow::ShadowInput;
use super::ssao::{SsaoFrameLocal, SsaoInput};
use super::transparent::TransparentInput;

/// draw_frame 的参数束：按特性分子束，系统签名只剩本束 + 主线程标记。
#[derive(SystemParam)]
pub(crate) struct FrameInput<'w, 's> {
    pub(super) gpu: FrameGpuInput<'w, 's>,
    pub(super) timing: FrameTimingInput<'w>,
    /// 全局管线逐段追踪：只读展示，不参与控制（overlay 管线总览与 BRP 读数用）。
    pub(super) frame_trace: ResMut<'w, FrameTrace>,
    pub(super) scene: SceneInput<'w, 's>,
    pub(super) frustum_cull: FrustumCullInput<'w>,
    pub(super) indirect: IndirectInput<'w>,
    pub(super) occlusion: OcclusionInput<'w>,
    pub(super) lod: LodInput<'w>,
    pub(super) shadow: ShadowInput<'w>,
    pub(super) post: PostInput<'w>,
    pub(super) cluster: ClusterInput<'w>,
    pub(super) transparent: TransparentInput<'w>,
    /// GPU 缺口快照：帧起在 fence 保护内读缺口标记环的结果，驻留管理器 tick（Last，帧
    /// 提交后）与 BRP census 经此消费，不直读环。
    pub(super) gap_snapshot: ResMut<'w, GapSnapshot>,
    pub(super) overlay: OverlayInput<'w, 's>,
    pub(super) gate: Local<'s, ResizeGate>,
    pub(super) logs: Local<'s, FrameLogs>,
    pub(super) occlusion_gate: Local<'s, OcclusionGate>,
    /// 求交器（9.4）：光线求交资源族 + 总开关；设备不支持时 ray/targets/pipelines 全缺席。
    pub(super) ray_tracing: RayTracingInput<'w>,
    pub(super) ray_tracing_local: Local<'s, RayTracingFrameLocal>,
    /// 表面缓存（9.5）：设置 + 常驻表 + 六条管线。
    pub(super) gi: GiInput<'w>,
    pub(super) gi_local: Local<'s, GiFrameLocal>,
    /// 环境光遮蔽（10.2）：半/全分辨率 AO 目标与关档 dummy（resize 级）。
    pub(super) ssao_targets: ResMut<'w, SsaoTargets>,
    /// 环境光遮蔽（10.2）：设置 + 两条 compute 管线。
    pub(super) ssao: SsaoInput<'w>,
    /// SSAO 的帧号（IGN 旋转的扰动源，不做时域累积）。
    pub(super) ssao_local: Local<'s, SsaoFrameLocal>,
    /// 屏幕空间反射（10.3）：HDR 拷贝与半分辨率反射图（resize 级）。
    pub(super) reflection_targets: ResMut<'w, ReflectionTargets>,
    /// 屏幕空间反射（10.3）：设置 + 三条管线。
    pub(super) reflection: ReflectionInput<'w>,
}

/// 求交器取用束：资源只在 光线求交支持且初始化链插入时存在，其余情况按 None 跳过整段。
#[derive(SystemParam)]
pub(super) struct RayTracingInput<'w> {
    /// 求交器宿主入口（BLAS 注册表 + 每帧 TLAS）。
    pub(super) ray: Option<ResMut<'w, RayScene>>,
    /// 光线求交总开关（BRP ray_tracing_set 写；init 恒插入）。
    pub(super) settings: Option<Res<'w, RayTracingSettings>>,
    /// 调试图 + 统计 + 光线求交描述符集（resize 级）。
    pub(super) targets: Option<ResMut<'w, RayTracingTargets>>,
    /// 两条光线求交 compute 管线。
    pub(super) pipelines: Option<Res<'w, RayTracingPipelines>>,
}

/// 帧共享的设备、帧槽、描述符表与上传通道取用束。
#[derive(SystemParam)]
pub(super) struct FrameGpuInput<'w, 's> {
    pub(super) ctx: Res<'w, Context>,
    pub(super) swapchain: ResMut<'w, Swapchain>,
    pub(super) frames: ResMut<'w, FramePool>,
    pub(super) tables: ResMut<'w, BindlessTextureTable>,
    pub(super) frame_uniform_table: ResMut<'w, FrameUniformTable>,
    pub(super) resized: MessageReader<'w, 's, WindowResized>,
    /// 普通帧只读票号，overlay 在场时还会提交图集上传。
    pub(super) uploader: ResMut<'w, Uploader>,
}

/// GPU 时戳与 CPU 帧样本账的取用束。
#[derive(SystemParam)]
pub(super) struct FrameTimingInput<'w> {
    pub(super) timer: ResMut<'w, GpuTimer>,
    pub(super) perf: ResMut<'w, PerfLedger>,
}

/// 本帧 compute 段的共享输入（备料单元的统一入参：槽位/上界/矩阵/在场行）。
pub(super) struct PassFrame<'a> {
    pub(super) slot: usize,
    /// 对象表已用槽上界（dispatch 线程数与标记环读写长度）。
    pub(super) bound: u32,
    pub(super) view_proj: Mat4,
    pub(super) screen: [f32; 2],
    /// 在场行实例槽号（诊断读数逐行计数的范围）。
    pub(super) live: &'a [u32],
}
