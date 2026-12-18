//! 一帧渲染功能的录制输入集合：一个字段一个功能束，字段按 `record_frame` 的 ①～⑪ 规范阶段
//! 消费时序排列。场景资源与规格不在这里，见 [`SceneResources`](super::scene_resources::SceneResources)。

use super::frame_pool::UploadWait;
use crate::render::core::binding::set_layout::DescSet;
use crate::render::effects::EffectRegistry;
use crate::render::resident::render_mode::RenderMode;
use crate::render::passes::debug_draw::{DebugLineDraw, OutlineFrameDraw};
use crate::render::passes::gi::GiFrameDraw;
use crate::render::passes::ibl::IblFrameDraw;
use crate::render::passes::lighting::cluster::ClusterFrameDraw;
use crate::render::passes::overlay::UiDraw;
use crate::render::passes::post::PostChainDraw;
use crate::render::passes::ray_tracing::RayTracingFrameDraw;
use crate::render::passes::reflection::ReflectionFrameDraw;
use crate::render::passes::shadow::passes::ShadowFrameDraw;
use crate::render::passes::ssao::SsaoFrameDraw;
use crate::render::passes::transparent::TransparentFrame;
use crate::render::passes::visibility::{CullDraw, HizFrameDraw, IndirectDraw, LodDraw};
use crate::render::resident::tables::instance_table::VisibilityRingOps;
use crate::render::stats::gpu_timer::GpuTimer;

/// ⑤ 表面缓存 GI 录制输入：可选绘制束（关档/冻结为 `None`）与合成第 6 集恒绑辐照度集
/// （`frame.scgi.x == 0` 时着色器不读它，集恒绑保 pipeline layout 恒定）。
pub struct GiFeatureDraw {
    pub draw: Option<GiFrameDraw>,
    pub scgi_set: DescSet,
}

/// ⑤ 环境光遮蔽录制输入：可选绘制束（关档为 `None`）与合成第 7 集恒绑 AO 集
/// （关档绑 1×1 白图乘 1.0 恒等，集恒绑保 pipeline layout 恒定）。
pub struct SsaoFeatureDraw {
    pub draw: Option<SsaoFrameDraw>,
    pub set: DescSet,
}

/// 衣服层四挂点派发上下文（供 `record_frame` 在对应挂点有活跃效果时按需组装只读 `EffectFrameView`；
/// 空注册表或总开关关闭时整条路径零指令、零屏障）。
pub struct FrameEffects<'a> {
    pub registry: &'a EffectRegistry,
    pub ray_scene_set: Option<DescSet>,
    pub render_mode: RenderMode,
    pub time_secs: f32,
    pub dt_secs: f32,
}

/// 一帧渲染功能的录制输入集合（`draw_frame` 组装，`record_frame` 消费）：一个字段一个功能束；
/// 场景资源与规格走 [`SceneResources`](super::scene_resources::SceneResources) 参数，不混进功能清单。
/// `None` 的可选段整段跳过。字段按 `record_frame` 的 ①～⑪ 阶段消费时序排列。
pub struct RenderFeatures<'a> {
    // ---- ① 帧首进场 ----
    /// GPU 帧计时：帧首 reset + 原点，段界打点见 [`TimestampPoint`](crate::render::stats::gpu_timer::TimestampPoint)；`None` = 队列族不支持 timestamp。
    pub timer: Option<&'a GpuTimer>,

    // ---- ② 前置计算（录制顺序即依赖序） ----
    /// `DeviceStorage` 可见性环（b3/b6/b8）的 GPU 侧默认填充、脏槽清零与异步诊断拷贝。
    pub visibility_ring_ops: VisibilityRingOps,
    /// 视锥剔除与阴影视锥标记（两者都关闭或空场为 `None`）。
    pub frustum_cull: Option<CullDraw>,
    /// Hi-Z：② 遮挡测试（门控 `Option`）+ ⑧ 金字塔归约（每帧必录）。
    pub hiz: HizFrameDraw<'a>,
    /// GPU LOD 选档（关闭/空场为 `None`；关闭时 host 已把档位环填 0）。
    pub lod: Option<LodDraw>,
    /// indirect 绘制命令组装（空场为 `None`）。
    pub indirect: Option<IndirectDraw>,
    /// 阴影：② 命令组装 + ③ 级联深度 + ⑤ 屏幕阴影遮罩与恒绑采样集。
    pub shadow: ShadowFrameDraw,
    /// 光源分簇：② build dispatch（空场 `None`）与恒绑采样集（合成/透明前向）。
    pub cluster: ClusterFrameDraw,
    /// 透明层：② 收集/排序/组装 + ⑦ 透明前向绘制（空场或无透明材质为 `None`）。
    pub transparent: Option<TransparentFrame<'a>>,
    /// 环境光照：② 烘焙（脏帧才录）与 ⑥/⑦ 绑进合成与透明前向的 IBL 集。
    pub ibl: IblFrameDraw<'a>,
    /// 光线求交：② BLAS 待建命令 + TLAS 构建 + 调试主射线；关/未就绪为 `None`。
    pub ray_tracing: Option<RayTracingFrameDraw<'a>>,

    // ---- ⑤ 屏幕前光照 ----
    /// 表面缓存 GI：⑤ 世界侧三件 + 屏幕链 + ⑨ 后调试视图，以及合成恒绑 SCGI 集。
    pub gi: GiFeatureDraw,
    /// 环境光遮蔽：⑤ 两段 dispatch 与合成恒绑 AO 集。
    pub ssao: SsaoFeatureDraw,

    // ---- ⑥ 主着色与反射 ----
    /// 屏幕空间反射：⑥ 紧接合成之后、透明层之前；关档或非 Lambert 调试模式为 `None`。
    pub reflection: Option<ReflectionFrameDraw>,

    // ---- ⑨ 后处理与呈现出口 + ⑩ 调试叠层与界面 ----
    /// ⑨/⑩ 后处理与呈现出口束：Exposure → Bloom → Tonemap → ColorScope → SMAA → neighborhood。
    pub post: PostChainDraw,
    /// ⑩ 选中物体外轮廓绘制束（无选中或关闭时 `None` 零开销）。
    pub selection_outline: Option<OutlineFrameDraw>,
    /// ⑩ 3D 调试线框绘制束（光源 Gizmo 等，无可见线时 `None` 跳过）。
    pub debug_lines: Option<DebugLineDraw>,
    /// ⑩ Egui 界面绘制束（无 UI 为 `None`）。
    pub ui: Option<UiDraw<'a>>,

    // ---- 衣服层四挂点（PreLighting / PostOpaqueAtmosphere / PostTransparent / PostTonemap） ----
    /// 可选衣服注册表与只读上下文元数据（`None` 或空注册表时零指令、零屏障）。
    pub effects: Option<FrameEffects<'a>>,

    // ---- ⑪ 出场提交 ----
    /// 图形提交对上传队列的跨队列等待（备料时刻快照，见 [`UploadWait`]）。
    pub upload_wait: UploadWait,
}
