//! 单份常驻 buffer 的访问形态：谁写、靠什么防覆盖。
//!
//! 只覆盖「一个 `GpuBuffer`」的形态；帧奇偶双份（逻辑一份、物理两份）由
//! [`FrameParity`](super::frame_parity::FrameParity) 表达，不在此枚举内。

/// 一份常驻 buffer 的访问形态。
///
/// 形态决定运行期由谁写、覆盖如何被排除。同一形态的 CPU 侧操作相同（构造初值 + 回读），
/// 差别全在 shader 的写协议里——所以它是声明，不是运行期分支。对照表见
/// `.agents/docs/笔记/资源更新与流送/Buffer形态总表.md`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidentUsage {
    /// I-1：宿主换槽写 + 旧槽延迟回收。宿主经上传批次改写，新槽先发布，旧槽等全部在飞
    /// draw 的 fence 后才复用（对象表）。
    HostSlotSwap,
    /// II-1：GPU 原子环形游标。shader `atomicAdd` 领槽，宿主运行期不写。
    GpuRingCursor,
    /// II-2：GPU 槽生命周期。抢槽 / 整理搬移 / 滚动释放，正反查指针维护归属。
    GpuSlotLifecycle,
    /// II-3：GPU 纪元标签。用帧号当标签仲裁，免逐帧清零。
    GpuEpochTag,
    /// II-5：GPU 每帧固定角色全量重写。每帧覆盖同一份（可自读上一帧历史）。
    GpuFrameRewrite,
}

impl ResidentUsage {
    /// 运行期是否由宿主写。只有 [`Self::HostSlotSwap`] 是；其余由 GPU 写，宿主只写初值、
    /// 只做回读。
    #[allow(dead_code)]
    #[must_use]
    pub fn is_host_written(self) -> bool {
        matches!(self, Self::HostSlotSwap)
    }
}
