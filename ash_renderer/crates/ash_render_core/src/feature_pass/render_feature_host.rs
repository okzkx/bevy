//! 统一独立渲染功能托管器（[`RenderFeatureHost`]）：
//! 统一承载全部走 `RenderFeature` + `RenderPass` 范式的 `Feature` 与 `Extension` 功能包，
//! 接管设置同步、每帧备料、多注入点零分配派发、提交后回执、窗口缩放重建、着色器热重载、
//! `FrameTrace` 汇报，以及退出时严格「先拆扩展 → 再拆特性」的反序析构。
//!
//! 硬护栏：
//! - `FeatureTier::Feature` 被锁定为核心常驻，调用 `unregister` 或 `set_enabled(..., false)` 将显式返回
//!   [`FeatureHostError::CoreFeatureProtected`] 拒绝执行；
//! - `FeatureTier::Extension` 支持单件开关、总开关一键归零（零指令零屏障）与随时卸载。

use std::fmt;

use ash::{vk, Device};
use bevy::prelude::{Resource, World};

use crate::error::{Result, VulkanError};
use crate::core::device::context::Context;
use crate::core::pipeline::pipeline_reloader::PipelineReloader;
use crate::stats::frame_trace::{FeaturePassTrace, FrameTrace, TraceState};
use crate::stats::gpu_timer::FrameMark;
use crate::stats::prepared::SegmentOutcome;

use super::feature_tier::FeatureTier;
use super::frame_blackboard::{FrameBlackboard, FrameBlackboardInit};
use super::render_feature::{FeaturePrepareCtx, FeatureResizeCtx, RenderFeature};
use super::render_pass::{PassExecuteCtx, RenderPassQueue};
use super::render_pass_event::RenderPassEvent;

/// 托管器对非法变更（如试图卸载或整包关闭核心特性）的显式拒绝错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureHostError {
    /// 核心常驻特性不允许整包卸载或整包关闭（应改调功能自身设置开关）。
    CoreFeatureProtected {
        id: &'static str,
        action: &'static str,
    },
    /// 同名 `id` 热替换时前后层级冲突（禁止用扩展覆盖特性或反向覆盖）。
    TierConflict {
        id: &'static str,
        existing: FeatureTier,
        incoming: FeatureTier,
    },
}

impl fmt::Display for FeatureHostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::CoreFeatureProtected { id, action } => write!(
                f,
                "特性层核心功能 `{id}` 受核心常驻护栏保护，禁止执行 `{action}`（请通过其设置资源调整算法开关或档位）"
            ),
            Self::TierConflict {
                id,
                existing,
                incoming,
            } => write!(
                f,
                "功能 `{id}` 注册层级冲突：已存在 {} 层实例，禁止以 {} 层覆盖",
                existing.label_zh(),
                incoming.label_zh()
            ),
        }
    }
}

impl std::error::Error for FeatureHostError {}

/// 单个已托管功能的只读摘要（供调试界面与远程查询使用，零 GPU 句柄）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureSummary {
    pub id: &'static str,
    pub label: &'static str,
    pub tier: FeatureTier,
    pub enabled: bool,
}

struct HostedFeature {
    feature: Box<dyn RenderFeature>,
    registration_seq: usize,
    prepared_this_frame: bool,
    last_outcome: SegmentOutcome,
    last_pass_count: u8,
    last_first_event: Option<RenderPassEvent>,
}

impl HostedFeature {
    /// 某托管功能包在当前总开关与单件开关组合下是否处于活跃态（核心特性恒活跃）。
    #[must_use]
    fn is_active(&self, extensions_enabled: bool) -> bool {
        self.feature.tier() != FeatureTier::Extension
            || (extensions_enabled && self.feature.is_enabled())
    }
}

/// 固定层级遍历顺序：先核心特性层，后外部扩展层。
const TIER_ORDER: [FeatureTier; 2] = [FeatureTier::Feature, FeatureTier::Extension];

/// 全局唯一独立渲染功能托管器（`Resource`；退出拆除时最先移除，严格早于基础层与常驻池）。
#[derive(Resource)]
pub struct RenderFeatureHost {
    extensions_enabled: bool,
    next_registration_seq: usize,
    features: Vec<HostedFeature>,
    blackboard: FrameBlackboard,
    queue: RenderPassQueue,
}

impl Default for RenderFeatureHost {
    fn default() -> Self {
        Self {
            extensions_enabled: true,
            next_registration_seq: 0,
            features: Vec::new(),
            blackboard: FrameBlackboard::default(),
            queue: RenderPassQueue::default(),
        }
    }
}

impl Drop for RenderFeatureHost {
    fn drop(&mut self) {
        self.teardown_in_strict_tier_order();
    }
}

impl RenderFeatureHost {
    /// 按严格「全部扩展逆注册序 → 全部特性逆注册序」析构所有托管功能包。
    fn teardown_in_strict_tier_order(&mut self) {
        let mut remaining = Vec::with_capacity(self.features.len());
        let mut extensions = Vec::new();
        for entry in self.features.drain(..) {
            if entry.feature.tier() == FeatureTier::Extension {
                extensions.push(entry);
            } else {
                remaining.push(entry);
            }
        }
        extensions.sort_by_key(|e| e.registration_seq);
        while let Some(entry) = extensions.pop() {
            drop(entry);
        }
        remaining.sort_by_key(|e| e.registration_seq);
        while let Some(entry) = remaining.pop() {
            drop(entry);
        }
    }

    /// 挂入一个 `Feature` 或 `Extension` 功能包；同名同层时原地热替换并立即 `Drop` 旧实例，
    /// 保留原有注册序；跨层同名覆盖返回 [`FeatureHostError::TierConflict`]。
    ///
    /// # Errors
    /// 当已有同名 `id` 且所属 [`FeatureTier`] 不一致时拒绝覆盖。
    pub fn register(
        &mut self,
        feature: Box<dyn RenderFeature>,
    ) -> std::result::Result<(), FeatureHostError> {
        let id = feature.id();
        let incoming_tier = feature.tier();
        if let Some(existing) = self.features.iter_mut().find(|h| h.feature.id() == id) {
            let existing_tier = existing.feature.tier();
            if existing_tier != incoming_tier {
                return Err(FeatureHostError::TierConflict {
                    id,
                    existing: existing_tier,
                    incoming: incoming_tier,
                });
            }
            existing.feature = feature;
            existing.prepared_this_frame = false;
            existing.last_outcome = SegmentOutcome::Unknown("刚替换");
            existing.last_pass_count = 0;
            existing.last_first_event = None;
            // 替换后旧通道队列里的 pass 索引不再可信，强制清空待下一帧重备料
            self.queue.clear();
            return Ok(());
        }
        let seq = self.next_registration_seq;
        self.next_registration_seq += 1;
        self.features.push(HostedFeature {
            feature,
            registration_seq: seq,
            prepared_this_frame: false,
            last_outcome: SegmentOutcome::Unknown("未备料"),
            last_pass_count: 0,
            last_first_event: None,
        });
        Ok(())
    }

    /// 拔除指定 `id` 的扩展功能包并立即 `Drop`（调用方须保证 GPU 空闲）；
    /// 对 `FeatureTier::Feature` 硬拒绝并返回 [`FeatureHostError::CoreFeatureProtected`]。
    ///
    /// # Errors
    /// 目标为 `FeatureTier::Feature` 核心常驻包时返回保护错误。
    pub fn unregister(&mut self, id: &str) -> std::result::Result<bool, FeatureHostError> {
        let Some(pos) = self.features.iter().position(|h| h.feature.id() == id) else {
            return Ok(false);
        };
        if self.features[pos].feature.tier().is_core_resident() {
            return Err(FeatureHostError::CoreFeatureProtected {
                id: self.features[pos].feature.id(),
                action: "unregister",
            });
        }
        let removed = self.features.remove(pos);
        drop(removed);
        // `Vec::remove` 会前移后续下标，清空旧队列防止悬空 feature_index
        self.queue.clear();
        Ok(true)
    }

    /// 按 `id` 单独切换某件功能包的启停态；对 `FeatureTier::Feature` 禁止整包关闭并返回保护错误。
    ///
    /// # Errors
    /// 试图将 `FeatureTier::Feature` 核心包设为 `enabled == false` 时返回保护错误。
    pub fn set_enabled(
        &mut self,
        id: &str,
        enabled: bool,
    ) -> std::result::Result<bool, FeatureHostError> {
        let Some(hosted) = self.features.iter_mut().find(|h| h.feature.id() == id) else {
            return Ok(false);
        };
        if hosted.feature.tier().is_core_resident() {
            if !enabled {
                return Err(FeatureHostError::CoreFeatureProtected {
                    id: hosted.feature.id(),
                    action: "disable",
                });
            }
            return Ok(true);
        }
        hosted.feature.set_enabled(enabled);
        Ok(true)
    }

    /// 仅清空全部扩展层功能包（逆注册序立即 `Drop`），完整保留全部核心常驻特性包。
    pub fn clear_extensions(&mut self) {
        let mut extensions = Vec::new();
        let mut kept = Vec::with_capacity(self.features.len());
        for entry in self.features.drain(..) {
            if entry.feature.tier() == FeatureTier::Extension {
                extensions.push(entry);
            } else {
                kept.push(entry);
            }
        }
        self.features = kept;
        self.queue.clear();
        extensions.sort_by_key(|e| e.registration_seq);
        while let Some(entry) = extensions.pop() {
            drop(entry);
        }
    }

    /// 扩展层总开关（关闭时全部扩展零备料、零录制、零屏障，退回纯净基础+特性基线）。
    #[must_use]
    pub fn extensions_enabled(&self) -> bool {
        self.extensions_enabled
    }

    /// 切换扩展层总开关（不影响任何 `FeatureTier::Feature` 核心功能）。
    pub fn set_extensions_enabled(&mut self, enabled: bool) {
        self.extensions_enabled = enabled;
    }

    /// 已托管功能包总数（含特性与扩展）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.features.len()
    }

    /// 当前是否未托管任何功能包。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.features.is_empty()
    }

    /// 已托管的特性功能包数量。
    #[must_use]
    pub fn feature_count(&self) -> usize {
        self.features
            .iter()
            .filter(|h| h.feature.tier() == FeatureTier::Feature)
            .count()
    }

    /// 已托管的扩展功能包数量。
    #[must_use]
    pub fn extension_count(&self) -> usize {
        self.features
            .iter()
            .filter(|h| h.feature.tier() == FeatureTier::Extension)
            .count()
    }

    /// 按具体类型只读查询已托管功能包（供各包 `port` 控制面、回读统计与 UI 快照复用）。
    #[must_use]
    pub fn feature<F: RenderFeature + 'static>(&self) -> Option<&F> {
        self.features
            .iter()
            .find_map(|h| h.feature.as_any().downcast_ref::<F>())
    }

    /// 按具体类型可变查询已托管功能包。
    #[must_use]
    pub fn feature_mut<F: RenderFeature + 'static>(&mut self) -> Option<&mut F> {
        self.features
            .iter_mut()
            .find_map(|h| h.feature.as_any_mut().downcast_mut::<F>())
    }

    /// 只读访问当前帧资源板。
    #[must_use]
    pub fn blackboard(&self) -> &FrameBlackboard {
        &self.blackboard
    }

    /// 可变访问当前帧资源板。
    #[must_use]
    pub fn blackboard_mut(&mut self) -> &mut FrameBlackboard {
        &mut self.blackboard
    }

    fn for_each_by_tier(&self, mut f: impl FnMut(FeatureTier, &HostedFeature)) {
        for tier in TIER_ORDER {
            for hosted in &self.features {
                if hosted.feature.tier() == tier {
                    f(tier, hosted);
                }
            }
        }
    }

    fn for_each_by_tier_mut(&mut self, mut f: impl FnMut(FeatureTier, &mut HostedFeature)) {
        for tier in TIER_ORDER {
            for hosted in &mut self.features {
                if hosted.feature.tier() == tier {
                    f(tier, hosted);
                }
            }
        }
    }

    fn try_for_each_by_tier_mut(
        &mut self,
        mut f: impl FnMut(FeatureTier, &mut HostedFeature) -> Result<()>,
    ) -> Result<()> {
        for tier in TIER_ORDER {
            for hosted in &mut self.features {
                if hosted.feature.tier() == tier {
                    f(tier, hosted)?;
                }
            }
        }
        Ok(())
    }

    /// 每帧绘制前从 Bevy `World` 同步全部已托管功能的纯数据设置（先特性后扩展）。
    pub fn extract_all_settings(&mut self, world: &mut World) {
        self.for_each_by_tier_mut(|_, hosted| hosted.feature.extract_settings(world));
    }

    /// 帧结束后将各功能包内部自适应更新的配置回写至 Bevy `World`。
    pub fn flush_all_world_updates(&mut self, world: &mut World) {
        self.for_each_by_tier_mut(|_, hosted| hosted.feature.flush_world_updates(world));
    }

    /// 每帧入口统一回调（早于 `fatal_pending` 判定，清除未提交帧资格）。
    pub fn on_frame_begin_all(&mut self) {
        for hosted in &mut self.features {
            hosted.feature.on_frame_begin();
        }
    }

    /// 当前帧槽 fence 等待完成后的统一回调（安全收割该槽上一轮异步回读统计）。
    pub fn on_slot_ready_all(&mut self, slot: usize) -> Result<()> {
        for hosted in &mut self.features {
            hosted.feature.on_slot_ready(slot)?;
        }
        Ok(())
    }

    /// 任一活跃托管功能包是否需要光追 TLAS 启用 MASK alpha test（已关闭的扩展不触发）。
    #[must_use]
    pub fn wants_rt_mask_alpha_test(&self) -> bool {
        self.features
            .iter()
            .any(|h| h.is_active(self.extensions_enabled) && h.feature.wants_rt_mask_alpha_test())
    }

    /// 开始新帧：刷新黑板并清空复用通道队列（稳态零堆分配）。
    pub fn begin_frame(&mut self, init: FrameBlackboardInit) {
        self.blackboard.begin_frame(init);
        self.queue.clear();
        for hosted in &mut self.features {
            hosted.prepared_this_frame = false;
            hosted.last_outcome = SegmentOutcome::Unknown("待备料");
            hosted.last_pass_count = 0;
            hosted.last_first_event = None;
        }
    }

    fn prepare_index(&mut self, idx: usize, ctx: Option<&Context>) -> Result<()> {
        let tier = self.features[idx].feature.tier();
        let seq = self.features[idx].registration_seq;
        self.queue.begin_feature_scope(idx, tier, seq);
        let outcome = {
            let mut prep_ctx = match ctx {
                Some(c) => FeaturePrepareCtx::new(c, &mut self.blackboard),
                None => FeaturePrepareCtx::for_headless_test(&mut self.blackboard),
            };
            self.features[idx]
                .feature
                .prepare(&mut prep_ctx, &mut self.queue)?
        };
        let (count, first_event) = self.queue.finish_feature_scope();
        self.features[idx].prepared_this_frame = true;
        self.features[idx].last_outcome = outcome.to_segment_outcome(count);
        self.features[idx].last_pass_count = count.min(u8::MAX as usize) as u8;
        self.features[idx].last_first_event = first_event;
        Ok(())
    }

    /// 内部备料分发（允许无显卡测试上下文复用同一套状态机与队列逻辑）。
    fn prepare_tier_inner(&mut self, tier: FeatureTier, ctx: Option<&Context>) -> Result<()> {
        for idx in 0..self.features.len() {
            if self.features[idx].feature.tier() != tier || self.features[idx].prepared_this_frame {
                continue;
            }
            if tier == FeatureTier::Extension {
                if !self.extensions_enabled {
                    self.features[idx].prepared_this_frame = true;
                    self.features[idx].last_outcome = SegmentOutcome::Disabled("扩展总开关关");
                    self.features[idx].last_pass_count = 0;
                    self.features[idx].last_first_event = None;
                    continue;
                }
                if !self.features[idx].feature.is_enabled() {
                    self.features[idx].prepared_this_frame = true;
                    self.features[idx].last_outcome = SegmentOutcome::Disabled("单件关闭");
                    self.features[idx].last_pass_count = 0;
                    self.features[idx].last_first_event = None;
                    continue;
                }
            }
            self.prepare_index(idx, ctx)?;
        }
        Ok(())
    }

    /// 执行指定层级全部功能包的每帧 `prepare` 并收集入队通道。
    ///
    /// # Errors
    /// 任一功能包 `prepare` 失败（如按新分辨率懒重建目标失败）。
    pub fn prepare_tier(&mut self, tier: FeatureTier, ctx: &Context) -> Result<()> {
        self.prepare_tier_inner(tier, Some(ctx))
    }

    #[doc(hidden)]
    pub fn prepare_all_headless(&mut self) -> Result<()> {
        if self.features.is_empty() {
            self.queue.finalize();
            return Ok(());
        }
        self.prepare_tier_inner(FeatureTier::Feature, None)?;
        self.prepare_tier_inner(FeatureTier::Extension, None)?;
        self.finalize_queue();
        Ok(())
    }

    #[doc(hidden)]
    pub fn resize_all_headless(&mut self, extent: vk::Extent2D) -> Result<(usize, usize)> {
        let rc = FeatureResizeCtx::for_headless_test(extent);
        self.resize_all_idle(&rc)
    }

    #[doc(hidden)]
    #[must_use]
    pub fn queued_passes_for(&self, event: RenderPassEvent) -> Vec<(&'static str, &'static str)> {
        self.queue
            .passes_for(event)
            .iter()
            .filter_map(|entry| {
                let hosted = self.features.get(entry.feature_index)?;
                let pass = hosted.feature.render_pass(entry.pass_index)?;
                Some((hosted.feature.id(), pass.id()))
            })
            .collect()
    }

    /// 执行全部特性层功能包的每帧备料。
    ///
    /// # Errors
    /// 任一特性包 `prepare` 失败。
    pub fn prepare_features(&mut self, ctx: &Context) -> Result<()> {
        self.prepare_tier(FeatureTier::Feature, ctx)
    }

    /// 执行全部扩展层功能包的每帧备料。
    ///
    /// # Errors
    /// 任一扩展包 `prepare` 失败。
    pub fn prepare_extensions(&mut self, ctx: &Context) -> Result<()> {
        self.prepare_tier(FeatureTier::Extension, ctx)
    }

    /// 锁定本帧通道队列排序与 `O(1)` 注入点索引（应在全部 `prepare_*` 完成后调用一次）。
    pub fn finalize_queue(&mut self) {
        self.queue.finalize();
    }

    /// 一次性完成全部特性与扩展备料并锁定队列索引（空宿主时零开销）。
    ///
    /// # Errors
    /// 任一功能包 `prepare` 失败。
    pub fn prepare_all(&mut self, ctx: &Context) -> Result<()> {
        if self.features.is_empty() {
            self.queue.finalize();
            return Ok(());
        }
        self.prepare_features(ctx)?;
        self.prepare_extensions(ctx)?;
        self.finalize_queue();
        Ok(())
    }

    /// 指定注入点本帧是否存在待执行通道（`O(1)` 快判）。
    #[must_use]
    pub fn has_active_passes(&self, event: RenderPassEvent) -> bool {
        self.queue.has_passes(event)
    }

    /// 按确定顺序派发指定注入点的全部已入队通道，返回实际录制的通道数量（空点位 `O(1)` 零开销返回）。
    pub fn execute_event(
        &self,
        event: RenderPassEvent,
        device: &Device,
        cb: vk::CommandBuffer,
        mark: Option<&FrameMark<'_>>,
    ) -> usize {
        let passes = self.queue.passes_for(event);
        if passes.is_empty() {
            return 0;
        }
        let pass_ctx = PassExecuteCtx::new(device, cb, &self.blackboard, mark);
        let mut executed = 0usize;
        for entry in passes {
            let hosted = self.features.get(entry.feature_index);
            debug_assert!(
                hosted.is_some(),
                "RenderPassQueue 引用了越界的 feature_index={}",
                entry.feature_index
            );
            if let Some(hosted) = hosted {
                let pass = hosted.feature.render_pass(entry.pass_index);
                debug_assert!(
                    pass.is_some(),
                    "功能 {} 的 render_pass({}) 返回 None",
                    hosted.feature.id(),
                    entry.pass_index
                );
                if let Some(pass) = pass {
                    pass.execute(&pass_ctx);
                    executed += 1;
                }
            }
        }
        executed
    }

    /// 整帧命令提交成功后统一触发各功能包回执（先特性后扩展；关掉的扩展不触发）。
    pub fn on_submitted_all(&mut self, slot: usize) {
        let extensions_enabled = self.extensions_enabled;
        self.for_each_by_tier_mut(|_, hosted| {
            if hosted.is_active(extensions_enabled) {
                hosted.feature.on_submitted(slot);
            }
        });
    }

    /// 统一驱动全部已托管功能响应窗口缩放（前提：调用方已完成唯一 1 次 `device_wait_idle`）。
    /// 返回 `(特性重建数, 扩展重建数)`。
    ///
    /// # Errors
    /// 任一功能包缩窗重建失败。
    pub fn resize_all_idle(&mut self, rc: &FeatureResizeCtx<'_>) -> Result<(usize, usize)> {
        let mut feature_count = 0usize;
        let mut extension_count = 0usize;
        self.try_for_each_by_tier_mut(|tier, hosted| {
            hosted.feature.resize_idle(rc).map_err(|e| {
                VulkanError::Init(format!(
                    "{} 功能 {} resize 重建失败: {e}",
                    tier.label_zh(),
                    hosted.feature.id()
                ))
            })?;
            match tier {
                FeatureTier::Feature => feature_count += 1,
                FeatureTier::Extension => extension_count += 1,
            }
            Ok(())
        })?;
        Ok((feature_count, extension_count))
    }

    /// 统一驱动全部已托管功能响应着色器热重载（前提：调用方已完成唯一 1 次 `device_wait_idle`）。
    ///
    /// # Errors
    /// 任一功能包管线重建失败。
    pub fn reload_all_pipelines_idle(&mut self, reloader: &mut PipelineReloader<'_>) -> Result<()> {
        self.try_for_each_by_tier_mut(|_, hosted| hosted.feature.reload_pipelines_idle(reloader))
    }

    /// 通知全部已托管功能响应整场景卸载，清空旧场缓存与时域历史。
    pub fn on_scene_unloaded_all(&mut self) {
        for hosted in &mut self.features {
            hosted.feature.on_scene_unloaded();
        }
    }

    /// 查询指定 `id` 托管功能包本帧最近一次备料的自报追踪结论（供主干 `FrameTrace` 同步静态阶段行）。
    #[must_use]
    pub fn feature_outcome(&self, id: &str) -> Option<SegmentOutcome> {
        self.features
            .iter()
            .find(|h| h.feature.id() == id)
            .map(|h| h.last_outcome)
    }

    /// 将全部已托管功能包的本帧运行/跳过状态汇报到 [`FrameTrace`]（空表零迭代）。
    pub fn write_trace(&self, trace: &mut FrameTrace) {
        self.for_each_by_tier(|tier, hosted| {
            hosted.feature.write_segment_trace(trace);
            let (state, reason) = outcome_to_trace(hosted.last_outcome);
            trace.push_feature_pass(FeaturePassTrace {
                feature_id: hosted.feature.id(),
                feature_label: hosted.feature.label(),
                tier: tier.to_pack_tier(),
                state,
                reason,
                pass_count: hosted.last_pass_count,
                first_event: hosted.last_first_event.map(RenderPassEvent::label_zh),
            });
        });
    }

    /// 导出全部已托管功能包的只读摘要清单（按 先特性后扩展 与注册序）。
    #[must_use]
    pub fn summaries(&self) -> Vec<FeatureSummary> {
        let mut out = Vec::with_capacity(self.features.len());
        self.for_each_by_tier(|tier, hosted| {
            out.push(FeatureSummary {
                id: hosted.feature.id(),
                label: hosted.feature.label(),
                tier,
                enabled: hosted.feature.is_enabled(),
            });
        });
        out
    }
}

fn outcome_to_trace(outcome: SegmentOutcome) -> (TraceState, Option<&'static str>) {
    match outcome {
        SegmentOutcome::Recorded => (TraceState::Recorded, None),
        SegmentOutcome::RecordedNote(note) => (TraceState::Recorded, Some(note)),
        SegmentOutcome::Disabled(reason) => (TraceState::Disabled, Some(reason)),
        SegmentOutcome::AutoSkipped(reason) => (TraceState::AutoSkipped, Some(reason)),
        SegmentOutcome::NotReady(reason) => (TraceState::NotReady, Some(reason)),
        SegmentOutcome::Unknown(reason) => (TraceState::Unknown, Some(reason)),
    }
}
