//! 全局渲染管线逐段追踪：本帧每个 pass / 功能段的录制状态、跳过原因与已打点 GPU 毫秒。
//!
//! 由 `draw_frame` 在门控算完之后覆盖写，overlay 管线总览只读展示，**不参与任何渲染决策**。
//! 只记录能证实的事实：门控为假记设置关，空场 / 空透明 / 非 Lambert 这类宿主过滤记自动
//! 跳过，能力未就绪单列一档；进了段但宿主无法证实内部是否早退的记未知，不猜。
//!
//! [`SegmentId`] 的顺序就是展示顺序：① 帧首、② compute 前置（含子步骤）、② 小计、③–⑨
//! 各段，最后是合成与 ⑧ 后处理段下挂的五个功能子行。

use bevy::prelude::*;

/// 追踪段总数（23 条主行 + 5 个功能子行）。
pub const SEGMENT_COUNT: usize = 28;

/// 管线链上的一行。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SegmentId {
    // —— ①
    FrameStart,
    // —— ② compute 前置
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
    ComputeTotal,
    // —— ③–⑨
    ShadowDepth,
    GBuffer,
    Scgi,
    Ssao,
    Composite,
    Ssr,
    TransparentForward,
    HiZReduce,
    Bloom,
    PostProcess,
    Submit,
    // —— 合成 / ⑧ 下挂的功能子行
    SubSky,
    SubExposure,
    SubColorScope,
    SubTonemap,
    SubSmaa,
}

impl SegmentId {
    /// 全部段，按展示顺序排列；下标即数组下标。
    pub const ALL: [Self; SEGMENT_COUNT] = [
        Self::FrameStart,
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
        Self::ComputeTotal,
        Self::ShadowDepth,
        Self::GBuffer,
        Self::Scgi,
        Self::Ssao,
        Self::Composite,
        Self::Ssr,
        Self::TransparentForward,
        Self::HiZReduce,
        Self::Bloom,
        Self::PostProcess,
        Self::Submit,
        Self::SubSky,
        Self::SubExposure,
        Self::SubColorScope,
        Self::SubTonemap,
        Self::SubSmaa,
    ];

    /// 数组下标。
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// 面板显示名。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::FrameStart => "① 帧首：进场 + 计时起点",
            Self::Ibl => "IBL 烘焙 + 应用",
            Self::RayTracingTlas => "TLAS 组装 / 构建",
            Self::RayTracingDebug => "调试图主射线",
            Self::FrustumCull => "视锥剔除",
            Self::HiZOcclusion => "Hi-Z 遮挡剔除",
            Self::Lod => "GPU LOD 选档",
            Self::Indirect => "indirect 命令组装",
            Self::ShadowCommands => "阴影命令组装",
            Self::ClusterBuild => "光源分簇",
            Self::TransparentCollect => "透明收集 / 排序",
            Self::ComputeTotal => "② compute 前置（10 项子步骤）",
            Self::ShadowDepth => "③ 阴影 depth pass",
            Self::GBuffer => "④ G-buffer",
            Self::Scgi => "④.5 表面缓存 GI（SCGI）",
            Self::Ssao => "④.6 环境光遮蔽（SSAO）",
            Self::Composite => "合成（HDR 光照 + 天空）",
            Self::Ssr => "④.7 屏幕空间反射（SSR）",
            Self::TransparentForward => "⑤ 透明前向",
            Self::HiZReduce => "⑥ Hi-Z 归约",
            Self::Bloom => "⑦ Bloom 泛光链",
            Self::PostProcess => "⑧ 后处理（tonemap + SMAA + UI）",
            Self::Submit => "⑨ 出场 + 提交",
            Self::SubSky => "天空背景（Sky）",
            Self::SubExposure => "自动曝光（Exposure）",
            Self::SubColorScope => "颜色校验（ColorScope）",
            Self::SubTonemap => "色调映射（Tonemap）",
            Self::SubSmaa => "抗锯齿（SMAA）",
        }
    }

    /// 是否是挂在父段下的功能子行（展示时缩进、无独立 ms）。
    #[must_use]
    pub const fn is_sub(self) -> bool {
        matches!(
            self,
            Self::SubSky
                | Self::SubExposure
                | Self::SubColorScope
                | Self::SubTonemap
                | Self::SubSmaa
        )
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

/// 一个功能段在备料阶段自报的追踪结论：取代帧循环末尾集中猜测跳过原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentOutcome {
    /// 本帧已生成录制束，将在录制阶段执行。
    Recorded,
    /// 本帧已录制并附带简短状态说明（如 IBL 仅应用无重烘）。
    RecordedNote(&'static str),
    /// 设置开关关闭。
    Disabled(&'static str),
    /// 宿主按本帧条件自动跳过（空场 / 非 Lambert / 冻结等）。
    AutoSkipped(&'static str),
    /// 能力或资源尚未就绪。
    NotReady(&'static str),
    /// 无法证实是否录制。
    Unknown(&'static str),
}

/// 功能备料的统一返回：录制束（`None` = 本帧不录）与本段自报追踪结论同源产出。
#[derive(Debug)]
pub struct Prepared<D> {
    pub draw: Option<D>,
    pub outcome: SegmentOutcome,
}

impl<D> Prepared<D> {
    #[must_use]
    pub fn recorded(draw: D) -> Self {
        Self {
            draw: Some(draw),
            outcome: SegmentOutcome::Recorded,
        }
    }

    #[must_use]
    pub fn disabled(reason: &'static str) -> Self {
        Self {
            draw: None,
            outcome: SegmentOutcome::Disabled(reason),
        }
    }

    #[must_use]
    pub fn skipped(reason: &'static str) -> Self {
        Self {
            draw: None,
            outcome: SegmentOutcome::AutoSkipped(reason),
        }
    }

    #[must_use]
    pub fn not_ready(reason: &'static str) -> Self {
        Self {
            draw: None,
            outcome: SegmentOutcome::NotReady(reason),
        }
    }

    #[must_use]
    pub fn unknown(reason: &'static str) -> Self {
        Self {
            draw: None,
            outcome: SegmentOutcome::Unknown(reason),
        }
    }

    #[must_use]
    pub fn is_recorded(&self) -> bool {
        self.draw.is_some()
    }
}

/// 一行的状态 + 跳过原因 + 已打点 GPU 毫秒。
#[derive(Clone, Copy, Debug)]
pub struct SegmentStatus {
    pub state: TraceState,
    /// 跳过原因或补充说明；录制且无需说明时为空。
    pub reason: Option<&'static str>,
    /// 只填有独立 timestamp 的段；None = 并入父段读数。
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

/// 本帧管线追踪：draw_frame 覆盖写，overlay 只读。
#[derive(Resource, Debug)]
pub struct FrameTrace {
    frame: u64,
    statuses: [SegmentStatus; SEGMENT_COUNT],
}

impl Default for FrameTrace {
    fn default() -> Self {
        Self {
            frame: 0,
            statuses: [SegmentStatus::default(); SEGMENT_COUNT],
        }
    }
}

impl FrameTrace {
    /// 新帧开始：帧号 +1，全部段回到未知，等宿主逐段落状态。
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.statuses = [SegmentStatus::default(); SEGMENT_COUNT];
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

    /// 本帧录制的段数（不含子行与 ② 小计）。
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
