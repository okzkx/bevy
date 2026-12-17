//! 帧阶段单一元数据真源：集中声明整帧着色顺序（①～⑪）、三层归属（骨架/皮肤/调试工具壳）、
//! 中文展示名、父子折叠分组、开关控制类型、GPU 计时提取与详情页跳转语义。
//!
//! `frame_trace.rs`、`driver/render_loop/stage_state.rs` 与 `overlay/tool_window/pipeline_overview.rs`
//! 全部直接消费本模块中的 [`FRAME_STAGES`]，避免四处各自维护一份阶段顺序表。

use crate::render::core::pipeline::render_pack_lifecycle::RenderPackTier;

use super::frame_trace::{SegmentId, SEGMENT_COUNT};
use super::perf_ledger::FrameSample;

/// 管线列表中的父子折叠分组。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageGroup {
    /// 顶层主阶段行。
    TopLevel,
    /// ② 前置计算下的 10 项子步骤。
    ComputeSub,
    /// ⑥ 主着色合成下的功能子行。
    CompositeSub,
    /// ⑨ 后处理与呈现出口下的功能子行。
    PostSub,
}

/// 阶段行可绑定的用户开关（对应既有 `*Settings.enabled` 字段）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageToggle {
    Ibl,
    RayTracingTlas,
    RayTracingDebug,
    Cull,
    Occlusion,
    Lod,
    Shadow,
    Gi,
    Ssao,
    Ssr,
    Bloom,
    Sky,
    ColorScope,
    Tonemap,
    Smaa,
}

/// 阶段行的开关列展示语义。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageControl {
    /// 绑定用户可切换开关。
    Toggle(StageToggle),
    /// 骨架必录主干（不可关），附常开原因说明。
    AlwaysOn(&'static str),
    /// 无独立用户开关，随场景或上级条件自动决定。
    Auto(&'static str),
}

/// 详情跳转目标页（纯渲染语义枚举，隔离 overlay 具体 UI 页类型）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageDetailPage {
    Culling,
    Shading,
    Shadow,
    Gi,
    Ssao,
    Ssr,
    Sky,
    Post,
    Color,
    RayTracing,
}

/// 单条帧阶段的完整静态元数据（顺序 = GPU 真实执行序 = 面板展示序）。
#[derive(Clone, Copy)]
pub struct FrameStageSpec {
    pub id: SegmentId,
    pub tier: RenderPackTier,
    pub label: &'static str,
    pub group: StageGroup,
    /// 若本行可展开/折叠下属子组，指向该子组。
    pub expand_group: Option<StageGroup>,
    pub control: StageControl,
    pub detail_page: Option<StageDetailPage>,
    /// 有独立 GPU timestamp 读数时从 [`FrameSample`] 提取毫秒数；`None` 表示耗时并入父段。
    pub gpu_ms: Option<fn(&FrameSample) -> f32>,
}

/// 整帧阶段规范定义表（唯一真源）：① 帧首进场 → ② 前置计算 → ③ 阴影深度 → ④ 几何 G-buffer →
/// ⑤ 屏幕前光照 → ⑥ 主着色与反射 → ⑦ 透明前向 → ⑧ Hi-Z 深度归约 → ⑨ 后处理与呈现出口 →
/// ⑩ 调试叠层与界面 → ⑪ 出场提交。
pub const FRAME_STAGES: [FrameStageSpec; SEGMENT_COUNT] = [
    // ---- ① 帧首进场 ----
    FrameStageSpec {
        id: SegmentId::FrameStart,
        tier: RenderPackTier::Skeleton,
        label: "① 帧首进场（屏障 + 计时起点）",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::AlwaysOn("骨架：进场屏障与计时起点，每帧必录"),
        detail_page: None,
        gpu_ms: None,
    },
    // ---- ② 前置计算 ----
    FrameStageSpec {
        id: SegmentId::ComputeTotal,
        tier: RenderPackTier::Skeleton,
        label: "② 前置计算（10 项子步骤）",
        group: StageGroup::TopLevel,
        expand_group: Some(StageGroup::ComputeSub),
        control: StageControl::AlwaysOn("骨架：② 前置计算总段（点左侧 ▶/▼ 展开子步骤）"),
        detail_page: None,
        gpu_ms: Some(|s| s.gpu_compute_ms),
    },
    FrameStageSpec {
        id: SegmentId::Ibl,
        tier: RenderPackTier::Skin,
        label: "IBL 烘焙与应用",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Ibl),
        detail_page: Some(StageDetailPage::Gi),
        gpu_ms: Some(|s| s.gpu_ibl_capture_ms),
    },
    FrameStageSpec {
        id: SegmentId::RayTracingTlas,
        tier: RenderPackTier::Skeleton,
        label: "光追 TLAS 构建",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::RayTracingTlas),
        detail_page: Some(StageDetailPage::RayTracing),
        gpu_ms: Some(|s| s.gpu_ray_tracing_tlas_ms),
    },
    FrameStageSpec {
        id: SegmentId::RayTracingDebug,
        tier: RenderPackTier::DebugShell,
        label: "光追调试主射线",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::RayTracingDebug),
        detail_page: Some(StageDetailPage::RayTracing),
        gpu_ms: Some(|s| s.gpu_ray_tracing_rays_ms),
    },
    FrameStageSpec {
        id: SegmentId::FrustumCull,
        tier: RenderPackTier::Skeleton,
        label: "视锥剔除",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Cull),
        detail_page: Some(StageDetailPage::Culling),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::HiZOcclusion,
        tier: RenderPackTier::Skeleton,
        label: "Hi-Z 遮挡剔除",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Occlusion),
        detail_page: Some(StageDetailPage::Culling),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::Lod,
        tier: RenderPackTier::Skeleton,
        label: "GPU LOD 选档",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Lod),
        detail_page: Some(StageDetailPage::Culling),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::Indirect,
        tier: RenderPackTier::Skeleton,
        label: "indirect 绘制命令组装",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Auto("自动"),
        detail_page: Some(StageDetailPage::Culling),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::ShadowCommands,
        tier: RenderPackTier::Skin,
        label: "阴影命令组装",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Auto("随③"),
        detail_page: Some(StageDetailPage::Shadow),
        gpu_ms: Some(|s| s.gpu_shadow_build_ms),
    },
    FrameStageSpec {
        id: SegmentId::ClusterBuild,
        tier: RenderPackTier::Skin,
        label: "光源分簇",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Auto("自动"),
        detail_page: Some(StageDetailPage::Shadow),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::TransparentCollect,
        tier: RenderPackTier::Skeleton,
        label: "透明收集与排序",
        group: StageGroup::ComputeSub,
        expand_group: None,
        control: StageControl::Auto("自动"),
        detail_page: None,
        gpu_ms: None,
    },
    // ---- ③ 阴影深度 ----
    FrameStageSpec {
        id: SegmentId::ShadowDepth,
        tier: RenderPackTier::Skin,
        label: "③ 阴影深度（CSM 级联）",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Shadow),
        detail_page: Some(StageDetailPage::Shadow),
        gpu_ms: Some(|s| s.gpu_shadow_ms),
    },
    // ---- ④ 几何 G-buffer ----
    FrameStageSpec {
        id: SegmentId::GBuffer,
        tier: RenderPackTier::Skeleton,
        label: "④ 几何 G-buffer",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::AlwaysOn("骨架：④ 几何 G-buffer，每帧必录"),
        detail_page: Some(StageDetailPage::Shading),
        gpu_ms: Some(|s| s.gpu_gbuffer_ms),
    },
    // ---- [穿衣挂点 PreLighting 位于 ④ 与 ⑤ 之间] ----
    // ---- ⑤ 屏幕前光照（SCGI / SSAO / 屏幕阴影） ----
    FrameStageSpec {
        id: SegmentId::Scgi,
        tier: RenderPackTier::Skin,
        label: "⑤ 屏幕前光照 · 表面缓存 GI（SCGI）",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Gi),
        detail_page: Some(StageDetailPage::Gi),
        gpu_ms: Some(|s| s.gpu_gi_ms),
    },
    FrameStageSpec {
        id: SegmentId::Ssao,
        tier: RenderPackTier::Skin,
        label: "⑤ 屏幕前光照 · 环境光遮蔽（SSAO）",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Ssao),
        detail_page: Some(StageDetailPage::Ssao),
        gpu_ms: Some(|s| s.gpu_ssao_ms),
    },
    FrameStageSpec {
        id: SegmentId::ScreenShadow,
        tier: RenderPackTier::Skin,
        label: "⑤ 屏幕前光照 · 屏幕阴影遮罩",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::Auto("随③"),
        detail_page: Some(StageDetailPage::Shadow),
        gpu_ms: Some(|s| s.gpu_shadow_eval_ms),
    },
    // ---- ⑥ 主着色与反射（延迟合成 + SSR） ----
    FrameStageSpec {
        id: SegmentId::Composite,
        tier: RenderPackTier::Skeleton,
        label: "⑥ 主着色合成（HDR 光照 + 天空）",
        group: StageGroup::TopLevel,
        expand_group: Some(StageGroup::CompositeSub),
        control: StageControl::AlwaysOn("骨架：⑥ 延迟主着色合成，含程序化天空背景"),
        detail_page: None,
        gpu_ms: Some(|s| s.gpu_composite_ms),
    },
    FrameStageSpec {
        id: SegmentId::SubSky,
        tier: RenderPackTier::Skin,
        label: "程序化天空背景（Sky）",
        group: StageGroup::CompositeSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Sky),
        detail_page: Some(StageDetailPage::Sky),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::Ssr,
        tier: RenderPackTier::Skin,
        label: "⑥ 屏幕空间反射（SSR）",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Ssr),
        detail_page: Some(StageDetailPage::Ssr),
        gpu_ms: Some(|s| s.gpu_ssr_ms),
    },
    // ---- [穿衣挂点 PostOpaqueAtmosphere 位于 ⑥ 与 ⑦ 之间] ----
    // ---- ⑦ 透明前向 ----
    FrameStageSpec {
        id: SegmentId::TransparentForward,
        tier: RenderPackTier::Skeleton,
        label: "⑦ 透明前向绘制",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::Auto("自动"),
        detail_page: None,
        gpu_ms: Some(|s| s.gpu_transparent_ms),
    },
    // ---- [穿衣挂点 PostTransparent 位于 ⑦ 与 ⑧ 之间] ----
    // ---- ⑧ 深度金字塔 Hi-Z 归约 ----
    FrameStageSpec {
        id: SegmentId::HiZReduce,
        tier: RenderPackTier::Skeleton,
        label: "⑧ Hi-Z 深度金字塔归约",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::AlwaysOn("骨架：⑧ Hi-Z 深度归约（供下帧遮挡与 SSR）"),
        detail_page: None,
        gpu_ms: Some(|s| s.gpu_hiz_ms),
    },
    // ---- ⑨ 后处理与呈现出口 ----
    FrameStageSpec {
        id: SegmentId::Bloom,
        tier: RenderPackTier::Skin,
        label: "⑨ 后处理 · Bloom 泛光链",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Bloom),
        detail_page: Some(StageDetailPage::Post),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::PostProcess,
        tier: RenderPackTier::Skeleton,
        label: "⑨ 后处理与呈现出口（曝光 / Tonemap / SMAA）",
        group: StageGroup::TopLevel,
        expand_group: Some(StageGroup::PostSub),
        control: StageControl::AlwaysOn("骨架：⑨ HDR→LDR 呈现出口与抗锯齿"),
        detail_page: None,
        gpu_ms: Some(|s| s.gpu_present_ms),
    },
    FrameStageSpec {
        id: SegmentId::SubExposure,
        tier: RenderPackTier::Skin,
        label: "自动曝光（Exposure）",
        group: StageGroup::PostSub,
        expand_group: None,
        control: StageControl::Auto("随模式"),
        detail_page: Some(StageDetailPage::Color),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::SubColorScope,
        tier: RenderPackTier::DebugShell,
        label: "颜色校验（ColorScope）",
        group: StageGroup::PostSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::ColorScope),
        detail_page: Some(StageDetailPage::Color),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::SubTonemap,
        tier: RenderPackTier::Skeleton,
        label: "色调映射（Tonemap）",
        group: StageGroup::PostSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Tonemap),
        detail_page: Some(StageDetailPage::Post),
        gpu_ms: None,
    },
    FrameStageSpec {
        id: SegmentId::SubSmaa,
        tier: RenderPackTier::Skeleton,
        label: "抗锯齿（SMAA）",
        group: StageGroup::PostSub,
        expand_group: None,
        control: StageControl::Toggle(StageToggle::Smaa),
        detail_page: Some(StageDetailPage::Post),
        gpu_ms: None,
    },
    // ---- [穿衣挂点 PostTonemap 位于 ⑨ 与 ⑩ 之间] ----
    // ---- ⑩ 调试叠层与界面 ----
    FrameStageSpec {
        id: SegmentId::DebugOverlay,
        tier: RenderPackTier::DebugShell,
        label: "⑩ 调试叠层与界面（描边 / Gizmo / Egui）",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::Auto("按需"),
        detail_page: None,
        gpu_ms: None,
    },
    // ---- ⑪ 出场呈现提交 ----
    FrameStageSpec {
        id: SegmentId::Submit,
        tier: RenderPackTier::Skeleton,
        label: "⑪ 出场屏障与队列提交",
        group: StageGroup::TopLevel,
        expand_group: None,
        control: StageControl::AlwaysOn("骨架：⑪ 交换链转呈现布局与提交，每帧必录"),
        detail_page: None,
        gpu_ms: None,
    },
];

/// 按 [`SegmentId`] O(1) 读取唯一真源元数据。
#[must_use]
pub const fn stage_spec(id: SegmentId) -> &'static FrameStageSpec {
    &FRAME_STAGES[id.index()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_stages_table_matches_segment_ids_one_to_one_without_patch_numbers() {
        assert_eq!(FRAME_STAGES.len(), SegmentId::ALL.len());
        for (i, spec) in FRAME_STAGES.iter().enumerate() {
            assert_eq!(spec.id, SegmentId::ALL[i], "FRAME_STAGES[{i}] 顺序必须与 SegmentId::ALL 对齐");
            assert_eq!(spec.id.index(), i);
            assert!(
                !spec.label.contains(".5")
                    && !spec.label.contains(".6")
                    && !spec.label.contains(".1")
                    && !spec.label.contains(".2"),
                "阶段名不得残留历史补丁编号: {}",
                spec.label
            );
        }
    }

    #[test]
    fn every_sub_stage_follows_its_parent_group() {
        let mut active_parent_group = None;
        for spec in &FRAME_STAGES {
            match spec.group {
                StageGroup::TopLevel => {
                    active_parent_group = spec.expand_group;
                }
                sub => {
                    assert_eq!(
                        active_parent_group,
                        Some(sub),
                        "子阶段 {} 必须紧跟在其父阶段之后",
                        spec.label
                    );
                }
            }
        }
    }
}
