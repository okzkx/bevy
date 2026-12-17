//! draw_frame 的参数束：按特性分子束声明本系统要取用的资源，编排逻辑在
//! [`super::draw_frame`]。束只声明"系统要什么资源"，不含帧逻辑；帧槽 UBO/环写入与
//! dispatch 都在 `super::prepare` 的各族单元里完成。

use bevy::{ecs::system::SystemParam, prelude::*, window::WindowResized};

use super::prepare::{
    ClusterInput, DebugDrawInput, EmissiveGizmoCache, GiInput, IblInput, OverlayInput, PostInput,
    ReflectionInput, ShadowInput, SsaoInput, TransparentInput, VisibilityInput,
};
use crate::{
    driver::{
        diagnostics::FrameLogs,
        resize::ResizeGate,
        view::{SceneAabbCache, SceneInput},
    },
    render::{
        debug_draw_prep::DebugLineVertex, BindlessTextureTable, Context, EffectRegistry, FramePool,
        FrameTrace, FrameUniformTable, GiFrameState, GpuTimer, PerfLedger, RayTracingGpu,
        RayTracingSettings, Swapchain, Uploader,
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

/// 求交器取用束：设置 + 可选自治 GPU 包（设备不支持时 `gpu` 缺席）。
#[derive(SystemParam)]
pub(in crate::driver) struct RayTracingInput<'w> {
    /// 光线求交总开关（BRP ray_tracing_set 写；由统一设置入口注册）。
    pub(crate) settings: Option<Res<'w, RayTracingSettings>>,
    /// 求交器自治 GPU 运行时包（含 RayScene + RaySceneSet + 懒分配 RayDebugTargets + 管线 + 跨帧状态机）。
    pub(crate) gpu: Option<ResMut<'w, RayTracingGpu>>,
}

/// draw_frame 的参数束：按特性分子束，系统签名只剩本束 + 主线程标记。
#[derive(SystemParam)]
pub(crate) struct FrameInput<'w, 's> {
    pub(in crate::driver::render_loop) gpu: FrameGpuInput<'w, 's>,
    pub(in crate::driver::render_loop) timing: FrameTimingInput<'w>,
    /// 全局管线逐段追踪：只读展示，不参与控制（overlay 管线总览与 BRP 读数用）。
    pub(in crate::driver::render_loop) frame_trace: ResMut<'w, FrameTrace>,
    pub(in crate::driver::render_loop) scene: SceneInput<'w, 's>,
    /// 环境光照取用束（设置 + 自治 GPU 运行时包）。
    pub(in crate::driver::render_loop) ibl: IblInput<'w>,
    /// 可见性链取用束（自治 GPU 包 + 视锥/遮挡/LOD/indirect 设置与诊断账面）。
    pub(in crate::driver::render_loop) visibility: VisibilityInput<'w>,
    pub(in crate::driver::render_loop) shadow: ShadowInput<'w>,
    pub(in crate::driver::render_loop) post: PostInput<'w>,
    pub(in crate::driver::render_loop) cluster: ClusterInput<'w, 's>,
    pub(in crate::driver::render_loop) transparent: TransparentInput<'w>,
    /// GPU 缺口快照：帧起在 fence 保护内读缺口标记环的结果，驻留管理器 tick（Last，帧
    /// 提交后）与 BRP census 经此消费，不直读环。
    pub(in crate::driver::render_loop) gap_snapshot: ResMut<'w, GapSnapshot>,
    pub(in crate::driver::render_loop) overlay: OverlayInput<'w, 's>,
    /// 3D 调试线框、光源 Gizmo 与选中物体描边取用束（默认关闭/未选中时零成本）。
    pub(in crate::driver::render_loop) debug_draw: DebugDrawInput<'w, 's>,
    /// 衣服层动态效果注册表（默认空列表零成本，随唯一 resize 同步重建并在四挂点按需派发）。
    pub(in crate::driver::render_loop) effects: ResMut<'w, EffectRegistry>,
    pub(in crate::driver::render_loop) gate: Local<'s, ResizeGate>,
    pub(in crate::driver::render_loop) logs: Local<'s, FrameLogs>,
    /// 场景世界 AABB 缓存（静态帧零遍历，实例表脏时重算）。
    pub(in crate::driver::render_loop) scene_aabb_cache: Local<'s, SceneAabbCache>,
    /// 求交器：光线求交资源族 + 总开关；设备不支持时 `gpu` 缺席。
    pub(in crate::driver::render_loop) ray_tracing: RayTracingInput<'w>,
    /// 表面缓存：设置 + 自治 GPU 运行时包 + 跨帧状态。
    pub(in crate::driver::render_loop) gi: GiInput<'w>,
    pub(in crate::driver::render_loop) gi_local: Local<'s, GiFrameState>,
    /// 环境光遮蔽：设置 + 自治 GPU 运行时包（含目标/管线/帧号）。
    pub(in crate::driver::render_loop) ssao: SsaoInput<'w>,
    /// 屏幕空间反射：设置 + 自治 GPU 运行时包（含目标与三条管线）。
    pub(in crate::driver::render_loop) reflection: ReflectionInput<'w>,
    /// 在场环写入复用的字节 scratch 缓冲（稳态每帧零堆分配）。
    pub(in crate::driver::render_loop) presence_scratch: Local<'s, Vec<u8>>,
    /// 缺口标记环读回与零填充复用的字节 scratch 缓冲（稳态每帧零堆分配）。
    pub(in crate::driver::render_loop) gap_scratch: Local<'s, Vec<u8>>,
    /// 3D 调试线框 CPU 顶点复用的 scratch 缓冲（稳态每帧零堆分配）。
    pub(in crate::driver::render_loop) debug_line_scratch: Local<'s, Vec<DebugLineVertex>>,
    /// 自发光面光源聚合缓存（静态帧零全量遍历）。
    pub(in crate::driver::render_loop) emissive_gizmo_cache: Local<'s, EmissiveGizmoCache>,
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
