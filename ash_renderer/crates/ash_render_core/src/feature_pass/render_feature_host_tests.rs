//! `RenderFeatureHost` 单元测试：校验特性核心常驻护栏、跨层同名拦截、清空扩展保留特性、
//! 提交回执顺序以及退出严格「先全扩展逆序 → 后全特性逆序」析构契约。

use std::any::Any;
use std::sync::{Arc, Mutex};

use crate::error::Result;
use crate::feature_pass::{
    FeatureHostError, FeaturePrepareCtx, FeaturePrepareOutcome, FeatureTier, PassExecuteCtx,
    RenderFeature, RenderFeatureHost, RenderPass, RenderPassEvent, RenderPassQueue,
};
use crate::stats::frame_trace::{FrameTrace, TraceState};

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
fn core_feature_is_protected_from_unregister_disable_and_clear_extensions() {
    let submitted = Arc::new(Mutex::new(Vec::new()));
    let drops = Arc::new(Mutex::new(Vec::new()));
    let mut host = RenderFeatureHost::default();

    host.register(make_dummy(
        "ssao",
        FeatureTier::Feature,
        RenderPassEvent::PreLighting,
        &submitted,
        &drops,
    ))
    .unwrap();
    host.register(make_dummy(
        "fog",
        FeatureTier::Extension,
        RenderPassEvent::PostOpaqueAtmosphere,
        &submitted,
        &drops,
    ))
    .unwrap();

    // 特性拒绝卸载与整包关闭，也拒绝被扩展同名覆盖
    assert_eq!(
        host.unregister("ssao"),
        Err(FeatureHostError::CoreFeatureProtected {
            id: "ssao",
            action: "unregister",
        })
    );
    assert_eq!(
        host.set_enabled("ssao", false),
        Err(FeatureHostError::CoreFeatureProtected {
            id: "ssao",
            action: "disable",
        })
    );
    assert_eq!(
        host.register(make_dummy(
            "ssao",
            FeatureTier::Extension,
            RenderPassEvent::PostOpaqueAtmosphere,
            &submitted,
            &drops,
        )),
        Err(FeatureHostError::TierConflict {
            id: "ssao",
            existing: FeatureTier::Feature,
            incoming: FeatureTier::Extension,
        })
    );

    // 写入 FrameTrace 按先特性后扩展顺序汇总
    let mut trace = FrameTrace::default();
    trace.begin_frame();
    host.write_trace(&mut trace);
    assert_eq!(trace.feature_passes().len(), 2);
    assert_eq!(trace.feature_passes()[0].feature_id, "ssao");
    assert_eq!(trace.feature_passes()[1].feature_id, "fog");
    assert_eq!(trace.feature_passes()[0].state, TraceState::Unknown);

    // 清空扩展只拆扩展、保留特性
    host.clear_extensions();
    assert_eq!(host.feature_count(), 1);
    assert_eq!(host.extension_count(), 0);
    // 第一次是上面被拒的同名扩展临时实例 Drop，第二次是 clear_extensions 移除 fog
    assert_eq!(*drops.lock().unwrap(), vec!["ssao", "fog"]);
}

#[test]
fn host_drop_destroys_all_extensions_before_all_features_in_reverse_order() {
    let submitted = Arc::new(Mutex::new(Vec::new()));
    let drops = Arc::new(Mutex::new(Vec::new()));
    {
        let mut host = RenderFeatureHost::default();
        // 故意交错注册 Feature 与 Extension，验证退出拆除严格先全部 Extension 逆序，再全部 Feature 逆序
        host.register(make_dummy(
            "feature_a",
            FeatureTier::Feature,
            RenderPassEvent::PreLighting,
            &submitted,
            &drops,
        ))
        .unwrap();
        host.register(make_dummy(
            "ext_1",
            FeatureTier::Extension,
            RenderPassEvent::PostOpaqueAtmosphere,
            &submitted,
            &drops,
        ))
        .unwrap();
        host.register(make_dummy(
            "feature_b",
            FeatureTier::Feature,
            RenderPassEvent::AfterComposite,
            &submitted,
            &drops,
        ))
        .unwrap();
        host.register(make_dummy(
            "ext_2",
            FeatureTier::Extension,
            RenderPassEvent::PostTransparent,
            &submitted,
            &drops,
        ))
        .unwrap();

        assert!(host.feature::<DummyFeature>().is_some());
        host.on_submitted_all(0);
        assert_eq!(
            *submitted.lock().unwrap(),
            vec!["feature_a", "feature_b", "ext_1", "ext_2"]
        );
    }
    assert_eq!(
        *drops.lock().unwrap(),
        vec!["ext_2", "ext_1", "feature_b", "feature_a"]
    );
}

#[test]
fn core_feature_disabled_algorithm_still_publishes_fallback_ssao_set_and_stays_protected() {
    use ash::vk::{self, Handle};
    use crate::core::binding::set_layout::{DescSet, SetLayoutDesc};
    use crate::feature_pass::FrameBlackboardInit;
    use crate::stats::prepared::SegmentOutcome;

    static TEST_FALLBACK_SET: SetLayoutDesc = SetLayoutDesc {
        name: "test_fallback_ssao_set",
        bindings: &[],
        flags: vk::DescriptorSetLayoutCreateFlags::empty(),
    };

    struct FallbackFeatureSsao {
        fallback: DescSet,
        algo_enabled: bool,
    }
    impl RenderFeature for FallbackFeatureSsao {
        fn id(&self) -> &'static str {
            "ssao"
        }
        fn label(&self) -> &'static str {
            "SSAO 测试替身"
        }
        fn tier(&self) -> FeatureTier {
            FeatureTier::Feature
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
            ctx.blackboard.feature.ssao_set = Some(self.fallback);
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
    host.register(Box::new(FallbackFeatureSsao {
        fallback: dummy_set,
        algo_enabled: false,
    }))
    .unwrap();
    host.begin_frame(FrameBlackboardInit::default());
    host.prepare_all_headless().unwrap();

    assert_eq!(host.blackboard().feature.ssao_set, Some(dummy_set));
    assert!(!host.has_active_passes(RenderPassEvent::PreLighting));
    assert_eq!(
        host.feature_outcome("ssao"),
        Some(SegmentOutcome::Disabled("SsaoSettings.enabled=false"))
    );
    assert_eq!(
        host.set_enabled("ssao", false),
        Err(FeatureHostError::CoreFeatureProtected {
            id: "ssao",
            action: "disable",
        })
    );
}
