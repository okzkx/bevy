//! 一帧渲染功能的录制输入集合：一个字段一个功能束，字段按 `record_frame_steps` 的九段
//! 消费时序排列。场景资源与规格不在这里，见 [`SceneResources`](super::scene_resources::SceneResources)。

use super::frame_pool::UploadWait;
use crate::render::core::binding::set_layout::DescSet;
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

/// ④.5 表面缓存 GI 录制输入：可选绘制束（关档/冻结为 `None`）与合成第 6 集恒绑辐照度集
///（`frame.scgi.x == 0` 时着色器不读它，集恒绑保 pipeline layout 恒定）。
pub struct GiFeatureDraw {
    pub draw: Option<GiFrameDraw>,
    pub scgi_set: DescSet,
}

/// ④.6 环境光遮蔽录制输入：可选绘制束（关档为 `None`）与合成第 7 集恒绑 AO 集
///（关档绑 1×1 白图乘 1.0 恒等，集恒绑保 pipeline layout 恒定）。
pub struct SsaoFeatureDraw {
    pub draw: Option<SsaoFrameDraw>,
    pub set: DescSet,
}

/// 一帧渲染功能的录制输入集合（draw_frame 组装，`record_frame` 消费）：一个字段一个功能束；
/// 场景资源与规格走 [`SceneResources`] 参数，不混进功能清单。
/// `None` 的可选段整段跳过。字段按 `record_frame_steps` 的九段消费时序排列（① 帧首 → … → ⑨ 提交）。
pub struct RenderFeatures<'a> {
    // —— ① 帧首：计时 + 进场屏障（G-buffer 进场屏障读 res.gbuffer）——
    /// GPU 帧计时：帧首 reset + 原点，段界打点见 [`TimestampPoint`](crate::render::stats::gpu_timer::TimestampPoint)；None = 队列族不支持
    /// timestamp。
    pub timer: Option<&'a GpuTimer>,
    // —— ② compute 前置（录制顺序即依赖序）——
    /// `DeviceStorage` 可见性环（b3/b6/b8）的 GPU 侧默认填充、脏槽清零与异步诊断拷贝。
    pub visibility_ring_ops: VisibilityRingOps,
    /// 视锥剔除与阴影视锥标记（两者都关闭或空场为 None）。
    pub frustum_cull: Option<CullDraw>,
    /// Hi-Z：② 遮挡测试（门控 Option）+ ⑥ 金字塔归约（每帧都录）。
    pub hiz: HizFrameDraw<'a>,
    /// GPU LOD 选档（关闭/空场为 None；关闭时 host 已把档位环填 0）。屏障在 LodDraw::record 内。
    pub lod: Option<LodDraw>,
    /// indirect 命令组装（空场为 None）。命令写 → 绘制读的屏障在 IndirectDraw::record 内。
    pub indirect: Option<IndirectDraw>,
    /// shadow：命令组装 + depth pass（同门 Option）与恒绑 set/深度图。
    pub shadow: ShadowFrameDraw,
    /// 光源分簇：② build dispatch（空场 None）与恒绑 set（collect/合成/透明前向）。
    pub cluster: ClusterFrameDraw,
    /// 透明层：收集/排序/组装 dispatch + 透明绘制（空场或无透明材质为 None）。
    pub transparent: Option<TransparentFrame<'a>>,
    /// 环境光照：② 段烘焙（脏帧才录）与 ⑤ 段绑进合成/透明前向的 IBL 集。
    pub ibl: IblFrameDraw<'a>,
    /// 求交器：② 段 BLAS 待建命令 + TLAS 构建 + 调试图；光线求交关/未就绪为 None，
    /// 整段跳过（光线求交关时画面不变）。
    pub ray_tracing: Option<RayTracingFrameDraw<'a>>,
    /// 表面缓存：④.5 段回收三件 + 屏幕播种 + ⑧ 段调试视图，与合成第 6 集恒绑 SCGI 集。
    pub gi: GiFeatureDraw,
    /// 环境光遮蔽：④.6 段两段 dispatch，与合成第 7 集恒绑 AO 集。
    pub ssao: SsaoFeatureDraw,
    /// 屏幕空间反射：⑤.1 段「HDR 拷贝 → 半分辨率步进 → 反光合成」，插在合成与
    /// 透明层之间；关档或非 Lambert 调试模式为 None，整段跳过（零命令零屏障）。
    pub reflection: Option<ReflectionFrameDraw>,
    // —— ⑦⑧ 后链 + UI ——
    /// ⑦⑧ 后链束：Bloom → tonemap → SMAA → neighborhood（全部来自 `post`）。
    pub post: PostChainDraw,
    /// 本帧选中物体外轮廓绘制束（无选中网格实体或开关关闭时 `None` 跳过零开销）；
    /// 第一步在 neighborhood 之前写单通道剪影掩码，第二步在 neighborhood 之后、调试线与 UI 之前合成。
    pub selection_outline: Option<OutlineFrameDraw>,
    /// 本帧 3D 调试线框绘制束（光源 Gizmo 等，无可见线时 `None` 跳过）；画在 neighborhood 之后、UI 之前。
    pub debug_lines: Option<DebugLineDraw>,
    /// 本帧 UI 绘制束（无 UI 为 None）：overlay 线 + 绘制产物 + 顶点/索引环 buffer。
    pub ui: Option<UiDraw<'a>>,
    // —— ⑨ 提交 ——
    /// 图形提交对上传队列的跨队列等待（备料时刻快照，见 [`UploadWait`]）。
    pub upload_wait: UploadWait,
}
