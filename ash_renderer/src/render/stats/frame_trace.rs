//! 全局渲染管线逐段追踪：本帧每个阶段/子步骤的录制状态、跳过原因与已打点 GPU 毫秒。
//!
//! 由 `draw_frame` 在门控算完之后覆盖写，overlay 管线总览只读展示，**不参与任何渲染决策**。
//! 全部阶段的顺序、中文名、分层归属与 GPU 读数提取均来自单一真源 [`super::frame_stages::FRAME_STAGES`]。

use bevy::prelude::*;

use crate::render::core::pipeline::render_pack_lifecycle::RenderPackTier;

use super::frame_stages::{stage_spec, FrameStageSpec, StageGroup, FRAME_STAGES};
use super::perf_ledger::FrameSample;
use super::prepared::SegmentOutcome;

/// 追踪段总数（含主段与子步骤，与 [`FRAME_STAGES`] 严格等长）。
pub const SEGMENT_COUNT: usize = 30;

/// 管线链上的一行：变体顺序严格等于真实 GPU 执行序与面板展示序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SegmentId {
    // ---- ① 帧首进场 ----
    FrameStart,
    // ---- ② 前置计算及 10 项子步骤 ----
    ComputeTotal,
    Ibl,
    RayTracingTlas,
    RayTracingDebug,
    FrustumCull,
    HiZOcclusion,
    Lod,
    Indirect,
    ShadowCommands,
    ClusterBuild,
    TransparentCollect,
    // ---- ③ 阴影深度 ----
    ShadowDepth,
    // ---- ④ 几何 G-buffer ----
    GBuffer,
    // ---- ⑤ 屏幕前光照 ----
    Scgi,
    Ssao,
    ScreenShadow,
    // ---- ⑥ 主着色与反射 ----
    Composite,
    SubSky,
    Ssr,
    // ---- ⑦ 透明前向 ----
    TransparentForward,
    // ---- ⑧ Hi-Z 深度归约 ----
    HiZReduce,
    // ---- ⑨ 后处理与呈现出口 ----
    Bloom,
    PostProcess,
    SubExposure,
    SubColorScope,
    SubTonemap,
    SubSmaa,
    // ---- ⑩ 调试叠层与界面 ----
    DebugOverlay,
    // ---- ⑪ 出场提交 ----
    Submit,
}

impl SegmentId {
    /// 全部段，按执行序与展示序排列；下标恒等于枚举值。
    pub const ALL: [Self; SEGMENT_COUNT] = [
        Self::FrameStart,
        Self::ComputeTotal,
        Self::Ibl,
        Self::RayTracingTlas,
        Self::RayTracingDebug,
        Self::FrustumCull,
        Self::HiZOcclusion,
        Self::Lod,
        Self::Indirect,
        Self::ShadowCommands,
        Self::ClusterBuild,
        Self::TransparentCollect,
        Self::ShadowDepth,
        Self::GBuffer,
        Self::Scgi,
        Self::Ssao,
        Self::ScreenShadow,
        Self::Composite,
        Self::SubSky,
        Self::Ssr,
        Self::TransparentForward,
        Self::HiZReduce,
        Self::Bloom,
        Self::PostProcess,
        Self::SubExposure,
        Self::SubColorScope,
        Self::SubTonemap,
        Self::SubSmaa,
        Self::DebugOverlay,
        Self::Submit,
    ];

    /// 数组下标。
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// 唯一真源元数据。
    #[must_use]
    pub const fn spec(self) -> &'static FrameStageSpec {
        stage_spec(self)
    }

    /// 面板展示名（来自 [`FRAME_STAGES`] 单一真源）。
    #[must_use]
    pub const fn label(self) -> &'static str {
        self.spec().label
    }

    /// 渲染三层归属（骨架 / 皮肤 / 调试工具壳）。
    #[must_use]
    pub const fn tier(self) -> RenderPackTier {
        self.spec().tier
    }

    /// 是否是挂在父段下的功能子行（展示时缩进）。
    #[must_use]
    pub const fn is_sub(self) -> bool {
        !matches!(self.spec().group, StageGroup::TopLevel)
    }
}

/// 段在本帧的录制状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TraceState {
    /// 门控为真且录制束里有这一段：本帧真的录了。
    Recorded,
    /// 设置开关关（`*Settings.enabled == false`）。
    Disabled,
    /// 宿主按本帧条件自动跳过（空场 / 空透明 / 非 Lambert 等）。
    AutoSkipped,
    /// 能力或资源未就绪（设备不支持 / 初始化未完成）。
    NotReady,
    /// 无法证实（进了段但内部提前返回等）。
    #[default]
    Unknown,
}

impl TraceState {
    /// 状态点字形。
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Recorded => "●",
            Self::Disabled => "○",
            Self::AutoSkipped => "◐",
            Self::NotReady => "◇",
            Self::Unknown => "?",
        }
    }

    /// 状态文字。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Recorded => "录制",
            Self::Disabled => "设置关",
            Self::AutoSkipped => "自动跳过",
            Self::NotReady => "未就绪",
            Self::Unknown => "未知",
        }
    }
}

/// 一行的状态 + 跳过原因 + 已打点 GPU 毫秒。
#[derive(Clone, Copy, Debug)]
pub struct SegmentStatus {
    pub state: TraceState,
    /// 跳过原因或补充说明；录制且无需说明时为空。
    pub reason: Option<&'static str>,
    /// 只填有独立 timestamp 的段；`None` = 并入父段读数。
    pub ms: Option<f32>,
}

impl Default for SegmentStatus {
    fn default() -> Self {
        Self {
            state: TraceState::Unknown,
            reason: None,
            ms: None,
        }
    }
}

/// 独立托管通道（`RenderFeature` + `RenderPass`）的本帧追踪摘要行（零 Vulkan 句柄）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeaturePassTrace {
    pub feature_id: &'static str,
    pub feature_label: &'static str,
    pub tier: RenderPackTier,
    pub state: TraceState,
    pub reason: Option<&'static str>,
    pub pass_count: u8,
    pub first_event: Option<&'static str>,
}

/// 本帧管线追踪：`draw_frame` 覆盖写，overlay 只读。
#[derive(Resource, Debug)]
pub struct FrameTrace {
    frame: u64,
    statuses: [SegmentStatus; SEGMENT_COUNT],
    feature_passes: Vec<FeaturePassTrace>,
}

impl Default for FrameTrace {
    fn default() -> Self {
        Self {
            frame: 0,
            statuses: [SegmentStatus::default(); SEGMENT_COUNT],
            feature_passes: Vec::new(),
        }
    }
}

impl FrameTrace {
    /// 新帧开始：帧号 +1，全部静态段回到未知、清空动态通道表（保留容量，零堆分配）。
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.statuses = [SegmentStatus::default(); SEGMENT_COUNT];
        self.feature_passes.clear();
    }

    /// 追加一条由统一托管器自报的独立功能追踪摘要。
    pub fn push_feature_pass(&mut self, entry: FeaturePassTrace) {
        self.feature_passes.push(entry);
    }

    /// 读取本帧全部独立托管功能的追踪摘要（按先皮肤后衣服、同层按注册序）。
    #[must_use]
    pub fn feature_passes(&self) -> &[FeaturePassTrace] {
        &self.feature_passes
    }

    /// 落状态（无原因）。
    pub fn mark(&mut self, id: SegmentId, state: TraceState) {
        let slot = &mut self.statuses[id.index()];
        slot.state = state;
        slot.reason = None;
    }

    /// 落状态并带原因。
    pub fn mark_reason(&mut self, id: SegmentId, state: TraceState, reason: &'static str) {
        let slot = &mut self.statuses[id.index()];
        slot.state = state;
        slot.reason = Some(reason);
    }

    /// 按功能备料自报的 [`SegmentOutcome`] 落账。
    pub fn apply(&mut self, id: SegmentId, outcome: SegmentOutcome) {
        match outcome {
            SegmentOutcome::Recorded => self.mark(id, TraceState::Recorded),
            SegmentOutcome::RecordedNote(note) => {
                self.mark_reason(id, TraceState::Recorded, note);
            }
            SegmentOutcome::Disabled(reason) => self.mark_reason(id, TraceState::Disabled, reason),
            SegmentOutcome::AutoSkipped(reason) => {
                self.mark_reason(id, TraceState::AutoSkipped, reason);
            }
            SegmentOutcome::NotReady(reason) => self.mark_reason(id, TraceState::NotReady, reason),
            SegmentOutcome::Unknown(reason) => self.mark_reason(id, TraceState::Unknown, reason),
        }
    }

    /// 按 [`FRAME_STAGES`] 单一真源把最近一帧 GPU 耗时自动写入对应阶段。
    pub fn apply_gpu_sample(&mut self, sample: &FrameSample) {
        for spec in &FRAME_STAGES {
            if let Some(extract) = spec.gpu_ms {
                self.statuses[spec.id.index()].ms = Some(extract(sample));
            }
        }
    }

    /// 落本段独立 GPU 毫秒（只有打了 timestamp 的段才有）。
    pub fn set_ms(&mut self, id: SegmentId, ms: f32) {
        self.statuses[id.index()].ms = Some(ms);
    }

    /// 读一行的完整状态。
    #[must_use]
    pub fn status(&self, id: SegmentId) -> SegmentStatus {
        self.statuses[id.index()]
    }

    /// 已完成的帧号（从 1 起；首帧之前是 0）。
    #[must_use]
    pub fn frame_no(&self) -> u64 {
        self.frame
    }

    /// 本帧录制的顶层主段数（不含子行与 ② 汇总行）。
    #[must_use]
    pub fn recorded_count(&self) -> usize {
        SegmentId::ALL
            .iter()
            .filter(|id| !id.is_sub() && **id != SegmentId::ComputeTotal)
            .filter(|id| self.status(**id).state == TraceState::Recorded)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_matches_discriminants_in_order() {
        for (i, id) in SegmentId::ALL.iter().enumerate() {
            assert_eq!(*id as usize, i, "{} 的下标与数组位置不一致", id.label());
        }
    }

    #[test]
    fn begin_frame_resets_to_unknown() {
        let mut trace = FrameTrace::default();
        trace.mark(SegmentId::GBuffer, TraceState::Recorded);
        trace.begin_frame();
        assert_eq!(trace.frame_no(), 1);
        assert_eq!(trace.status(SegmentId::GBuffer).state, TraceState::Unknown);
        assert_eq!(trace.recorded_count(), 0);
    }

    #[test]
    fn recorded_count_skips_sub_rows_and_subtotal() {
        let mut trace = FrameTrace::default();
        trace.begin_frame();
        for id in [
            SegmentId::FrameStart,
            SegmentId::GBuffer,
            SegmentId::Composite,
            SegmentId::SubSky,
            SegmentId::Ibl,
            SegmentId::ComputeTotal,
        ] {
            trace.mark(id, TraceState::Recorded);
        }
        assert_eq!(trace.recorded_count(), 3);
    }

    #[test]
    fn apply_maps_every_outcome_variant() {
        let mut trace = FrameTrace::default();
        trace.begin_frame();
        trace.apply(SegmentId::Ssao, SegmentOutcome::Recorded);
        trace.apply(SegmentId::Ssr, SegmentOutcome::Disabled("off"));
        trace.apply(SegmentId::Scgi, SegmentOutcome::AutoSkipped("frozen"));
        trace.apply(SegmentId::RayTracingTlas, SegmentOutcome::NotReady("no rt"));
        trace.apply(SegmentId::Indirect, SegmentOutcome::Unknown("missing"));
        assert_eq!(trace.status(SegmentId::Ssao).state, TraceState::Recorded);
        assert_eq!(trace.status(SegmentId::Ssao).reason, None);
        assert_eq!(trace.status(SegmentId::Ssr).state, TraceState::Disabled);
        assert_eq!(trace.status(SegmentId::Ssr).reason, Some("off"));
        assert_eq!(trace.status(SegmentId::Scgi).state, TraceState::AutoSkipped);
        assert_eq!(
            trace.status(SegmentId::RayTracingTlas).state,
            TraceState::NotReady
        );
        assert_eq!(trace.status(SegmentId::Indirect).state, TraceState::Unknown);
    }
}
