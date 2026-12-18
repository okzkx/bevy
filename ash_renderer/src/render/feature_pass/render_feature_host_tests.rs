//! `RenderFeatureHost` 单元测试：校验皮肤核心常驻护栏、跨层同名拦截、清空衣物保留皮肤、
//! 提交回执顺序以及退出严格「先全衣物逆序 → 后全皮肤逆序」析构契约。

use std::any::Any;
use std::sync::{Arc, Mutex};

use crate::common::error::Result;
use crate::render::feature_pass::{
    FeatureHostError, FeaturePrepareCtx, FeaturePrepareOutcome, FeatureTier, PassExecuteCtx,
    RenderFeature, RenderFeatureHost, RenderPass, RenderPassEvent, RenderPassQueue,
};
use crate::render::stats::frame_trace::{FrameTrace, TraceState};

struct DummyPass {
    id: &'static str,
    event: RenderPassEvent,
    order: i32,
}

impl RenderPass for DummyPass {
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

struct DummyFeature {
    id: &'static str,
    label: &'static str,
    tier: FeatureTier,
    enabled: bool,
    pass: DummyPass,
    submitted: Arc<Mutex<Vec<&'static str>>>,
    drops: Arc<Mutex<Vec<&'static str>>>,
}

impl Drop for DummyFeature {
    fn drop(&mut self) {
        self.drops.lock().unwrap().push(self.id);
    }
}

impl RenderFeature for DummyFeature {
    fn id(&self) -> &'static str {
        self.id
    }
    fn label(&self) -> &'static str {
        self.label
    }
    fn tier(&self) -> FeatureTier {
        self.tier
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn is_enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
    fn prepare(
        &mut self,
        _ctx: &mut FeaturePrepareCtx<'_>,
        queue: &mut RenderPassQueue,
    ) -> Result<FeaturePrepareOutcome> {
        queue.enqueue_single(&self.pass);
        Ok(FeaturePrepareOutcome::Active)
    }
    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        (pass_index == 0).then_some(&self.pass as &dyn RenderPass)
    }
    fn on_submitted(&mut self, _slot: usize) {
        self.submitted.lock().unwrap().push(self.id);
    }
}

fn make_dummy(
    id: &'static str,
    tier: FeatureTier,
    event: RenderPassEvent,
    submitted: &Arc<Mutex<Vec<&'static str>>>,
    drops: &Arc<Mutex<Vec<&'static str>>>,
) -> Box<dyn RenderFeature> {
    Box::new(DummyFeature {
        id,
        label: id,
        tier,
        enabled: true,
        pass: DummyPass {
            id,
            event,
            order: 0,
        },
        submitted: Arc::clone(submitted),
        drops: Arc::clone(drops),
    })
}

#[test]
fn skin_is_protected_from_unregister_disable_and_clear_clothes() {
    let submitted = Arc::new(Mutex::new(Vec::new()));
    let drops = Arc::new(Mutex::new(Vec::new()));
    let mut host = RenderFeatureHost::default();

    host.register(make_dummy(
        "ssao",
        FeatureTier::Skin,
        RenderPassEvent::PreLighting,
        &submitted,
        &drops,
    ))
    .unwrap();
    host.register(make_dummy(
        "fog",
        FeatureTier::Clothes,
        RenderPassEvent::PostOpaqueAtmosphere,
        &submitted,
        &drops,
    ))
    .unwrap();

    // 皮肤拒绝卸载与整包关闭，也拒绝被衣物同名覆盖
    assert_eq!(
        host.unregister("ssao"),
        Err(FeatureHostError::CoreSkinProtected {
            id: "ssao",
            action: "unregister",
        })
    );
    assert_eq!(
        host.set_enabled("ssao", false),
        Err(FeatureHostError::CoreSkinProtected {
            id: "ssao",
            action: "disable",
        })
    );
    assert_eq!(
        host.register(make_dummy(
            "ssao",
            FeatureTier::Clothes,
            RenderPassEvent::PostOpaqueAtmosphere,
            &submitted,
            &drops,
        )),
        Err(FeatureHostError::TierConflict {
            id: "ssao",
            existing: FeatureTier::Skin,
            incoming: FeatureTier::Clothes,
        })
    );

    // 写入 FrameTrace 按先皮肤后衣服顺序汇总
    let mut trace = FrameTrace::default();
    trace.begin_frame();
    host.write_trace(&mut trace);
    assert_eq!(trace.feature_passes().len(), 2);
    assert_eq!(trace.feature_passes()[0].feature_id, "ssao");
    assert_eq!(trace.feature_passes()[1].feature_id, "fog");
    assert_eq!(trace.feature_passes()[0].state, TraceState::Unknown);

    // 清空衣物只拆衣物、保留皮肤
    host.clear_clothes();
    assert_eq!(host.skin_count(), 1);
    assert_eq!(host.clothes_count(), 0);
    // 第一次是上面被拒的同名衣物临时实例 Drop，第二次是 clear_clothes 移除 fog
    assert_eq!(*drops.lock().unwrap(), vec!["ssao", "fog"]);
}

#[test]
fn host_drop_destroys_all_clothes_before_all_skin_in_reverse_order() {
    let submitted = Arc::new(Mutex::new(Vec::new()));
    let drops = Arc::new(Mutex::new(Vec::new()));
    {
        let mut host = RenderFeatureHost::default();
        // 故意交错注册 Skin 与 Clothes，验证退出拆除严格先全部 Clothes 逆序，再全部 Skin 逆序
        host.register(make_dummy(
            "skin_a",
            FeatureTier::Skin,
            RenderPassEvent::PreLighting,
            &submitted,
            &drops,
        ))
        .unwrap();
        host.register(make_dummy(
            "clothes_1",
            FeatureTier::Clothes,
            RenderPassEvent::PostOpaqueAtmosphere,
            &submitted,
            &drops,
        ))
        .unwrap();
        host.register(make_dummy(
            "skin_b",
            FeatureTier::Skin,
            RenderPassEvent::AfterComposite,
            &submitted,
            &drops,
        ))
        .unwrap();
        host.register(make_dummy(
            "clothes_2",
            FeatureTier::Clothes,
            RenderPassEvent::PostTransparent,
            &submitted,
            &drops,
        ))
        .unwrap();

        assert!(host.feature::<DummyFeature>().is_some());
        host.on_submitted_all(0);
        assert_eq!(
            *submitted.lock().unwrap(),
            vec!["skin_a", "skin_b", "clothes_1", "clothes_2"]
        );
    }
    assert_eq!(
        *drops.lock().unwrap(),
        vec!["clothes_2", "clothes_1", "skin_b", "skin_a"]
    );
}

#[test]
fn skin_disabled_algorithm_still_publishes_fallback_ssao_set_and_stays_protected() {
    use ash::vk::{self, Handle};
    use crate::render::core::binding::set_layout::{DescSet, SetLayoutDesc};
    use crate::render::feature_pass::FrameBlackboardInit;
    use crate::render::stats::prepared::SegmentOutcome;

    static TEST_FALLBACK_SET: SetLayoutDesc = SetLayoutDesc {
        name: "test_fallback_ssao_set",
        bindings: &[],
        flags: vk::DescriptorSetLayoutCreateFlags::empty(),
    };

    struct FallbackSkinSsao {
        fallback: DescSet,
        algo_enabled: bool,
    }
    impl RenderFeature for FallbackSkinSsao {
        fn id(&self) -> &'static str {
            "ssao"
        }
        fn label(&self) -> &'static str {
            "SSAO 测试替身"
        }
        fn tier(&self) -> FeatureTier {
            FeatureTier::Skin
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
        fn prepare(
            &mut self,
            ctx: &mut FeaturePrepareCtx<'_>,
            _queue: &mut RenderPassQueue,
        ) -> Result<FeaturePrepareOutcome> {
            // 模拟算法关闭：不入队任何通道，但仍必须向帧资源板发布兜底集以保主合成布局恒定。
            ctx.blackboard.skin.ssao_set = Some(self.fallback);
            if !self.algo_enabled {
                return Ok(FeaturePrepareOutcome::Disabled("SsaoSettings.enabled=false"));
            }
            Ok(FeaturePrepareOutcome::Active)
        }
        fn render_pass(&self, _pass_index: usize) -> Option<&dyn RenderPass> {
            None
        }
    }

    let dummy_set = DescSet::new(&TEST_FALLBACK_SET, vk::DescriptorSet::from_raw(0xA0));
    let mut host = RenderFeatureHost::default();
    host.register(Box::new(FallbackSkinSsao {
        fallback: dummy_set,
        algo_enabled: false,
    }))
    .unwrap();
    host.begin_frame(FrameBlackboardInit::default());
    host.prepare_all_headless().unwrap();

    assert_eq!(host.blackboard().skin.ssao_set, Some(dummy_set));
    assert!(!host.has_active_passes(RenderPassEvent::PreLighting));
    assert_eq!(
        host.feature_outcome("ssao"),
        Some(SegmentOutcome::Disabled("SsaoSettings.enabled=false"))
    );
    assert_eq!(
        host.set_enabled("ssao", false),
        Err(FeatureHostError::CoreSkinProtected {
            id: "ssao",
            action: "disable",
        })
    );
}
