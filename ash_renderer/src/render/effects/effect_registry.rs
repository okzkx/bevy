//! 炫技衣服层动态注册表（[`EffectRegistry`]）：
//! 默认空列表，零显存、零命令、零屏障开销；一行 `register` 挂入新衣服，一行 `unregister`
//! 或关掉 `master_enabled` 即可干净退回纯净「骨架核心 + 皮肤」基线。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::{Result, VulkanError};
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::pipeline_reloader::PipelineReloader;

use super::effect_frame_view::EffectFrameView;
use super::effect_slot::EffectSlot;
use super::visual_effect::VisualEffect;

/// 单件已注册效果的只读摘要（供调试界面与远程查询使用，零 GPU 句柄）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectSummary {
    pub id: &'static str,
    pub label: &'static str,
    pub slot: EffectSlot,
    pub enabled: bool,
}

/// 衣服层动态注册表（全局唯一 `Resource`；退出拆除时最先移除，严格早于皮肤与骨架）。
#[derive(Resource)]
pub struct EffectRegistry {
    master_enabled: bool,
    effects: Vec<Box<dyn VisualEffect>>,
}

impl Default for EffectRegistry {
    fn default() -> Self {
        Self {
            master_enabled: true,
            effects: Vec::new(),
        }
    }
}

impl EffectRegistry {
    /// 挂入一件新视觉效果；若存在同名 `id` 则先安全替换旧实例，保持顺序确定。
    pub fn register(&mut self, effect: Box<dyn VisualEffect>) {
        let id = effect.id();
        if let Some(existing) = self.effects.iter_mut().find(|e| e.id() == id) {
            *existing = effect;
        } else {
            self.effects.push(effect);
        }
    }

    /// 按 `id` 拔除指定效果并立即释放其持有资源（调用方须保证 GPU 已空闲）；返回是否找到并移除。
    pub fn unregister(&mut self, id: &str) -> bool {
        let before = self.effects.len();
        self.effects.retain(|e| e.id() != id);
        self.effects.len() != before
    }

    /// 拔除全部已挂入效果。
    pub fn clear(&mut self) {
        self.effects.clear();
    }

    /// 已挂入的效果总数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.effects.len()
    }

    /// 当前是否未挂入任何效果（空列表在录制热路径上零指令、零屏障）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }

    /// 衣服层总开关（关闭时全四挂点立即退回纯净骨架+皮肤基线）。
    #[must_use]
    pub fn master_enabled(&self) -> bool {
        self.master_enabled
    }

    /// 切换衣服层总开关。
    pub fn set_master_enabled(&mut self, enabled: bool) {
        self.master_enabled = enabled;
    }

    /// 按 `id` 单独切换某件效果的启停状态；找到返回 `true`。
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Some(effect) = self.effects.iter_mut().find(|e| e.id() == id) {
            effect.set_enabled(enabled);
            true
        } else {
            false
        }
    }

    /// 按注册顺序遍历指定挂点上的全部启用效果（热路径零堆分配；关总开关或空表时零迭代）。
    fn active_in_slot(&self, slot: EffectSlot) -> impl Iterator<Item = &dyn VisualEffect> {
        let active = self.master_enabled && !self.effects.is_empty();
        self.effects.iter().filter_map(move |effect| {
            if active && effect.slot() == slot && effect.is_enabled() {
                Some(effect.as_ref())
            } else {
                None
            }
        })
    }

    /// 指定挂点当前是否存在至少一件处于启用态的效果（热路径 O(N) 小列表快判）。
    #[must_use]
    pub fn has_active_in_slot(&self, slot: EffectSlot) -> bool {
        self.active_in_slot(slot).next().is_some()
    }

    /// 按注册顺序派发指定挂点上的全部启用效果，返回实际录制的效果数量。
    pub fn record_slot(&self, slot: EffectSlot, view: &EffectFrameView<'_>) -> usize {
        if !self.master_enabled || self.effects.is_empty() {
            return 0;
        }
        let mut recorded = 0usize;
        for effect in self.active_in_slot(slot) {
            effect.record(view);
            recorded += 1;
        }
        recorded
    }

    /// 统一驱动全部已挂入效果响应窗口缩放（前提：调用方已完成唯一 1 次 `device_wait_idle`）。
    pub fn resize_all_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<usize> {
        let mut count = 0usize;
        for effect in &mut self.effects {
            effect
                .resize_idle(ctx, extent)
                .map_err(|e| VulkanError::Init(format!("衣服效果 {} resize 失败: {e}", effect.id())))?;
            count += 1;
        }
        Ok(count)
    }

    /// 统一驱动全部已挂入效果响应着色器热重载（前提：调用方已完成唯一 1 次 `device_wait_idle`）。
    pub fn reload_all_pipelines_idle(&mut self, reloader: &mut PipelineReloader<'_>) -> Result<()> {
        for effect in &mut self.effects {
            effect.reload_pipelines_idle(reloader)?;
        }
        Ok(())
    }

    /// 导出全部已注册效果的只读摘要（供调试面板与远程状态查询使用）。
    #[must_use]
    pub fn summaries(&self) -> Vec<EffectSummary> {
        self.effects
            .iter()
            .map(|e| EffectSummary {
                id: e.id(),
                label: e.label(),
                slot: e.slot(),
                enabled: e.is_enabled(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    struct DummyEffect {
        id: &'static str,
        label: &'static str,
        slot: EffectSlot,
        enabled: bool,
        recorded: Arc<AtomicUsize>,
        dropped: Arc<AtomicUsize>,
    }

    impl Drop for DummyEffect {
        fn drop(&mut self) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl VisualEffect for DummyEffect {
        fn id(&self) -> &'static str {
            self.id
        }

        fn label(&self) -> &'static str {
            self.label
        }

        fn slot(&self) -> EffectSlot {
            self.slot
        }

        fn is_enabled(&self) -> bool {
            self.enabled
        }

        fn set_enabled(&mut self, enabled: bool) {
            self.enabled = enabled;
        }

        fn record(&self, _view: &EffectFrameView<'_>) {
            self.recorded.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn empty_registry_has_zero_active_slots() {
        let reg = EffectRegistry::default();
        assert!(reg.is_empty());
        assert!(reg.master_enabled());
        for slot in EffectSlot::ALL {
            assert!(!reg.has_active_in_slot(slot));
        }
        assert!(reg.summaries().is_empty());
    }

    #[test]
    fn register_toggle_and_unregister_clothes_cleanly_without_leaks() {
        let mut reg = EffectRegistry::default();
        let rec_fog = Arc::new(AtomicUsize::new(0));
        let drop_fog = Arc::new(AtomicUsize::new(0));
        let drop_rain = Arc::new(AtomicUsize::new(0));

        reg.register(Box::new(DummyEffect {
            id: "dummy_fog",
            label: "测试体积雾",
            slot: EffectSlot::PostOpaqueAtmosphere,
            enabled: true,
            recorded: Arc::clone(&rec_fog),
            dropped: Arc::clone(&drop_fog),
        }));
        reg.register(Box::new(DummyEffect {
            id: "dummy_rain",
            label: "测试雨雪",
            slot: EffectSlot::PostTransparent,
            enabled: true,
            recorded: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::clone(&drop_rain),
        }));

        assert_eq!(reg.len(), 2);
        assert!(reg.has_active_in_slot(EffectSlot::PostOpaqueAtmosphere));
        assert!(reg.has_active_in_slot(EffectSlot::PostTransparent));
        assert!(!reg.has_active_in_slot(EffectSlot::PreLighting));
        assert!(!reg.has_active_in_slot(EffectSlot::PostTonemap));

        // 单独关闭雾效果
        assert!(reg.set_enabled("dummy_fog", false));
        assert!(!reg.has_active_in_slot(EffectSlot::PostOpaqueAtmosphere));
        assert!(reg.has_active_in_slot(EffectSlot::PostTransparent));

        // 关闭总开关 → 全四挂点干净退回纯净核心基线
        reg.set_master_enabled(false);
        for slot in EffectSlot::ALL {
            assert!(!reg.has_active_in_slot(slot));
        }

        // 一行拔除雾效果 → 立即 Drop 零泄漏
        assert!(reg.unregister("dummy_fog"));
        assert!(!reg.unregister("dummy_fog"));
        assert_eq!(drop_fog.load(Ordering::SeqCst), 1);
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.summaries()[0].id, "dummy_rain");

        // 清空剩余效果
        reg.clear();
        assert_eq!(drop_rain.load(Ordering::SeqCst), 1);
        assert!(reg.is_empty());
    }

    #[test]
    fn multi_slot_ordering_duplicate_id_replacement_and_world_teardown() {
        let mut reg = EffectRegistry::default();
        let drop_fog_v1 = Arc::new(AtomicUsize::new(0));
        let drop_fog_v2 = Arc::new(AtomicUsize::new(0));
        let drop_cloud = Arc::new(AtomicUsize::new(0));
        let drop_rain = Arc::new(AtomicUsize::new(0));
        let drop_grade = Arc::new(AtomicUsize::new(0));

        reg.register(Box::new(DummyEffect {
            id: "fog",
            label: "体积雾 v1",
            slot: EffectSlot::PostOpaqueAtmosphere,
            enabled: true,
            recorded: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::clone(&drop_fog_v1),
        }));
        reg.register(Box::new(DummyEffect {
            id: "rain",
            label: "雨雪",
            slot: EffectSlot::PostTransparent,
            enabled: true,
            recorded: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::clone(&drop_rain),
        }));
        reg.register(Box::new(DummyEffect {
            id: "cloud",
            label: "云层",
            slot: EffectSlot::PostOpaqueAtmosphere,
            enabled: true,
            recorded: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::clone(&drop_cloud),
        }));
        reg.register(Box::new(DummyEffect {
            id: "vignette",
            label: "风格化暗角",
            slot: EffectSlot::PostTonemap,
            enabled: true,
            recorded: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::clone(&drop_grade),
        }));

        // 验证每个挂点严格按注册序隔离派发
        let atmo_ids: Vec<&str> = reg
            .active_in_slot(EffectSlot::PostOpaqueAtmosphere)
            .map(VisualEffect::id)
            .collect();
        assert_eq!(atmo_ids, vec!["fog", "cloud"]);
        let trans_ids: Vec<&str> = reg
            .active_in_slot(EffectSlot::PostTransparent)
            .map(VisualEffect::id)
            .collect();
        assert_eq!(trans_ids, vec!["rain"]);
        let post_ids: Vec<&str> = reg
            .active_in_slot(EffectSlot::PostTonemap)
            .map(VisualEffect::id)
            .collect();
        assert_eq!(post_ids, vec!["vignette"]);
        assert_eq!(reg.active_in_slot(EffectSlot::PreLighting).count(), 0);

        // 同名 id 热替换：旧实例立即 Drop，原有挂点执行顺序保持不变
        reg.register(Box::new(DummyEffect {
            id: "fog",
            label: "体积雾 v2",
            slot: EffectSlot::PostOpaqueAtmosphere,
            enabled: true,
            recorded: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::clone(&drop_fog_v2),
        }));
        assert_eq!(drop_fog_v1.load(Ordering::SeqCst), 1);
        assert_eq!(drop_fog_v2.load(Ordering::SeqCst), 0);
        assert_eq!(reg.len(), 4);
        let atmo_ids_after: Vec<&str> = reg
            .active_in_slot(EffectSlot::PostOpaqueAtmosphere)
            .map(VisualEffect::id)
            .collect();
        assert_eq!(atmo_ids_after, vec!["fog", "cloud"]);
        assert_eq!(reg.summaries()[0].label, "体积雾 v2");

        // 模拟 Bevy World 挂载与退出移除：移出 EffectRegistry 即全部析构零泄漏
        let mut world = bevy::prelude::World::new();
        world.insert_resource(reg);
        assert!(world.remove_resource::<EffectRegistry>().is_some());
        assert_eq!(drop_fog_v2.load(Ordering::SeqCst), 1);
        assert_eq!(drop_cloud.load(Ordering::SeqCst), 1);
        assert_eq!(drop_rain.load(Ordering::SeqCst), 1);
        assert_eq!(drop_grade.load(Ordering::SeqCst), 1);
    }
}
