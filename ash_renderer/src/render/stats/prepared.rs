//! 功能段备料自报结果（[`SegmentOutcome`]）与录制束统一包装（[`Prepared`]）：
//! 备料期同源产出「录制束 (`Option<D>`) + 追踪状态」，取代帧循环末尾猜测跳过原因。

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
