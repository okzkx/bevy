//! 独立渲染通道接口（[`RenderPass`]）与零每帧堆分配的通道队列（[`RenderPassQueue`]）。
//!
//! 对应 Unity URP 的 `ScriptableRenderPass`：由所属 [`super::RenderFeature`] 长期持有，
//! 在 `prepare` 阶段按需入队到指定 [`RenderPassEvent`]，并在录制阶段经只读 [`PassExecuteCtx`]
//! 发出 GPU 命令。

use std::ops::Range;

use ash::{vk, Device};

use crate::render::stats::gpu_timer::{FrameMark, TimestampPoint};

use super::feature_tier::FeatureTier;
use super::frame_blackboard::FrameBlackboard;
use super::render_pass_event::RenderPassEvent;

/// 单个 [`RenderPass::execute`] 调用收到的只读录制上下文。
pub struct PassExecuteCtx<'a> {
    /// Vulkan 逻辑设备句柄。
    pub device: &'a Device,
    /// 当前帧槽处于录制态的主命令缓冲。
    pub cb: vk::CommandBuffer,
    /// 标准帧资源板（核心附件、通用集、相机/主光/时间、皮肤产出与衣物扩展槽）。
    pub blackboard: &'a FrameBlackboard,
    /// 可选帧级 GPU 递增时间戳打点器（核心皮肤通道可按原有 `TimestampPoint` 精准归因）。
    mark: Option<&'a FrameMark<'a>>,
}

impl<'a> PassExecuteCtx<'a> {
    /// 由托管器在派发注入点时构造只读录制上下文。
    #[must_use]
    pub(crate) fn new(
        device: &'a Device,
        cb: vk::CommandBuffer,
        blackboard: &'a FrameBlackboard,
        mark: Option<&'a FrameMark<'a>>,
    ) -> Self {
        Self {
            device,
            cb,
            blackboard,
            mark,
        }
    }

    /// 当前在飞帧槽下标（便捷转发自黑板）。
    #[must_use]
    pub fn slot(&self) -> usize {
        self.blackboard.timing.slot
    }

    /// 当前渲染分辨率（便捷转发自黑板）。
    pub fn extent(&self) -> vk::Extent2D {
        self.blackboard.timing.extent
    }

    /// 供已接入全帧 24 点时间戳表的核心皮肤通道写入精确段界点位（队列不支持时间戳时静默跳过）。
    pub(crate) fn mark_timestamp(&self, point: TimestampPoint) {
        if let Some(mark) = self.mark {
            mark.mark(point);
        }
    }

    /// 幂等补齐前置点位：若上一同点位通道跳过未执行，先在当前录制位置推进游标，防止耗时错归到前置段。
    pub(crate) fn ensure_timestamp_reached(&self, point: TimestampPoint) {
        if let Some(mark) = self.mark {
            mark.ensure_reached(point);
        }
    }

    /// 获取底层 `FrameMark` 只读引用（供需要多子点打点的皮肤录制束直接复用，如 GI/Shadow 级联）。
    #[must_use]
    pub(crate) fn frame_mark(&self) -> Option<&'a FrameMark<'a>> {
        self.mark
    }
}

/// 单次执行通道契约（类比 URP `ScriptableRenderPass`）。
///
/// 推荐放在功能包 `passes/` 子目录内按“一通道一文件”实现；每帧由所属 `RenderFeature::prepare`
/// 把当帧轻句柄/参数刷新进通道字段再推入 [`RenderPassQueue`]，录制阶段只读消费。
pub trait RenderPass: Send + Sync {
    /// 通道短标识（ASCII 蛇形名，如 `"ssao_main"` / `"shadow_depth"`）。
    fn id(&self) -> &'static str;

    /// 通道中文展示名（用于追踪与日志）。
    fn label(&self) -> &'static str;

    /// 声明挂入整帧主干的哪一个有序注入点。
    fn event(&self) -> RenderPassEvent;

    /// 同注入点、同层级内的局部排序值（越小越早执行，默认 `0`；相同时按注册序与入队序）。
    fn order(&self) -> i32 {
        0
    }

    /// 在声明的注入点录制本通道 GPU 命令。
    ///
    /// 约束：若临时更改了核心附件图像布局，离开前必须切回 `event().layout_contract()` 规定布局，
    /// 且不得留下未闭合的动态渲染。
    fn execute(&self, ctx: &PassExecuteCtx<'_>);
}

/// 入队后的轻量纯 `Copy` 通道句柄（零堆分配、零 Trait Object 装箱）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuedPass {
    pub(crate) feature_index: usize,
    pub(crate) pass_index: usize,
    pub(crate) tier: FeatureTier,
    pub(crate) event: RenderPassEvent,
    pub(crate) order: i32,
    pub(crate) registration_seq: usize,
    pub(crate) enqueue_seq: usize,
    pub(crate) pass_id: &'static str,
    pub(crate) pass_label: &'static str,
}

/// 跨帧复用容量的零堆分配渲染通道队列。
///
/// 在 `prepare` 阶段由各 `RenderFeature` 向其中推入轻量 [`QueuedPass`]；备料完成后调用
/// [`Self::finalize`] 原地稳定排序并构建各 [`RenderPassEvent`] 的 `O(1)` 连续切片索引，
/// 录制阶段按注入点零分配派发。
#[derive(Debug)]
pub struct RenderPassQueue {
    entries: Vec<QueuedPass>,
    event_ranges: [Range<usize>; RenderPassEvent::COUNT],
    active_feature_index: usize,
    active_tier: FeatureTier,
    active_registration_seq: usize,
    active_pushed_count: usize,
    active_first_event: Option<RenderPassEvent>,
    next_enqueue_seq: usize,
    finalized: bool,
}

impl Default for RenderPassQueue {
    fn default() -> Self {
        Self {
            entries: Vec::with_capacity(16),
            event_ranges: std::array::from_fn(|_| 0..0),
            active_feature_index: 0,
            active_tier: FeatureTier::Clothes,
            active_registration_seq: 0,
            active_pushed_count: 0,
            active_first_event: None,
            next_enqueue_seq: 0,
            finalized: false,
        }
    }
}

impl RenderPassQueue {
    /// 开始新一帧：清空全部入队条目与索引（保留 `Vec` 容量，稳态零堆分配）。
    pub fn clear(&mut self) {
        self.entries.clear();
        self.event_ranges = std::array::from_fn(|_| 0..0);
        self.active_pushed_count = 0;
        self.active_first_event = None;
        self.next_enqueue_seq = 0;
        self.finalized = false;
    }

    /// 托管器在调用某个 `RenderFeature::prepare` 之前绑定当前 Feature 作用域。
    pub(crate) fn begin_feature_scope(
        &mut self,
        feature_index: usize,
        tier: FeatureTier,
        registration_seq: usize,
    ) {
        self.active_feature_index = feature_index;
        self.active_tier = tier;
        self.active_registration_seq = registration_seq;
        self.active_pushed_count = 0;
        self.active_first_event = None;
        self.finalized = false;
    }

    /// 托管器在 `RenderFeature::prepare` 返回后取走该 Feature 本帧入队的通道数与首个注入点。
    #[must_use]
    pub(crate) fn finish_feature_scope(&self) -> (usize, Option<RenderPassEvent>) {
        (self.active_pushed_count, self.active_first_event)
    }

    /// 将当前 Feature 持有的某个 [`RenderPass`] 推入本帧队列（`pass_index` 须与
    /// [`super::RenderFeature::render_pass`] 返回的索引严格一致）。
    pub fn enqueue(&mut self, pass_index: usize, pass: &dyn RenderPass) {
        let event = pass.event();
        if self.active_first_event.is_none() {
            self.active_first_event = Some(event);
        }
        let enqueue_seq = self.next_enqueue_seq;
        self.next_enqueue_seq += 1;
        self.active_pushed_count += 1;
        self.entries.push(QueuedPass {
            feature_index: self.active_feature_index,
            pass_index,
            tier: self.active_tier,
            event,
            order: pass.order(),
            registration_seq: self.active_registration_seq,
            enqueue_seq,
            pass_id: pass.id(),
            pass_label: pass.label(),
        });
    }

    /// 单通道 Feature 快捷入队（固定 `pass_index = 0`）。
    pub fn enqueue_single(&mut self, pass: &dyn RenderPass) {
        self.enqueue(0, pass);
    }

    /// 全部 Feature `prepare` 结束后执行：原地按
    /// `(event, tier[先Skin后Clothes], order, registration_seq, enqueue_seq)` 排序，
    /// 并构建每个 [`RenderPassEvent`] 的 `O(1)` 连续区间索引（零堆分配）。
    pub fn finalize(&mut self) {
        self.entries.sort_unstable_by_key(|e| {
            (
                e.event,
                e.tier,
                e.order,
                e.registration_seq,
                e.enqueue_seq,
            )
        });
        let mut ranges: [Range<usize>; RenderPassEvent::COUNT] = std::array::from_fn(|_| 0..0);
        let mut idx = 0usize;
        for event in RenderPassEvent::ALL {
            let start = idx;
            while idx < self.entries.len() && self.entries[idx].event == event {
                idx += 1;
            }
            ranges[event.index()] = start..idx;
        }
        self.event_ranges = ranges;
        self.finalized = true;
    }

    /// 指定注入点本帧是否有待录制通道（`O(1)` 快判）。
    #[must_use]
    pub fn has_passes(&self, event: RenderPassEvent) -> bool {
        self.finalized && !self.event_ranges[event.index()].is_empty()
    }

    /// 取得指定注入点排好序的通道只读切片（`O(1)`）。
    #[must_use]
    pub fn passes_for(&self, event: RenderPassEvent) -> &[QueuedPass] {
        if !self.finalized {
            return &[];
        }
        &self.entries[self.event_ranges[event.index()].clone()]
    }

    /// 本帧已入队的通道总数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 本帧是否无任何待执行通道。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestPass {
        id: &'static str,
        event: RenderPassEvent,
        order: i32,
    }

    impl RenderPass for TestPass {
        fn id(&self) -> &'static str {
            self.id
        }

        fn label(&self) -> &'static str {
            self.id
        }

        fn event(&self) -> RenderPassEvent {
            self.event
        }

        fn order(&self) -> i32 {
            self.order
        }

        fn execute(&self, _ctx: &PassExecuteCtx<'_>) {}
    }

    #[test]
    fn queue_orders_skin_before_clothes_then_by_order_and_reuses_capacity() {
        let mut queue = RenderPassQueue::default();
        let clothes_pre = TestPass {
            id: "clothes_pre",
            event: RenderPassEvent::PreLighting,
            order: -100, // 即使衣物 order 更小，同注入点仍严格排在 Skin 之后
        };
        let skin_late = TestPass {
            id: "skin_late",
            event: RenderPassEvent::PreLighting,
            order: 200,
        };
        let skin_early = TestPass {
            id: "skin_early",
            event: RenderPassEvent::PreLighting,
            order: 100,
        };
        let clothes_post = TestPass {
            id: "clothes_post",
            event: RenderPassEvent::PostTransparent,
            order: 0,
        };

        // 故意先推 Clothes 再推 Skin，验证排序后严格为 Skin(early) → Skin(late) → Clothes
        queue.begin_feature_scope(0, FeatureTier::Clothes, 0);
        queue.enqueue(0, &clothes_pre);
        queue.enqueue(1, &clothes_post);
        assert_eq!(
            queue.finish_feature_scope(),
            (2, Some(RenderPassEvent::PreLighting))
        );

        queue.begin_feature_scope(1, FeatureTier::Skin, 1);
        queue.enqueue(0, &skin_late);
        queue.enqueue(1, &skin_early);
        queue.finalize();

        let pre_ids: Vec<&str> = queue
            .passes_for(RenderPassEvent::PreLighting)
            .iter()
            .map(|p| p.pass_id)
            .collect();
        assert_eq!(pre_ids, vec!["skin_early", "skin_late", "clothes_pre"]);

        let post_ids: Vec<&str> = queue
            .passes_for(RenderPassEvent::PostTransparent)
            .iter()
            .map(|p| p.pass_id)
            .collect();
        assert_eq!(post_ids, vec!["clothes_post"]);
        assert!(!queue.has_passes(RenderPassEvent::AfterComposite));

        // 跨帧 clear 复用容量不重分配
        let cap = queue.entries.capacity();
        queue.clear();
        assert!(queue.is_empty());
        assert_eq!(queue.entries.capacity(), cap);
    }
}
