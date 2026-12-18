//! 扩展层标准 6 件套与多通道端到端样板实证（纯 `#[cfg(test)]`，零死代码进入生产包）。
//!
//! 按标准扩展 6 件套组织模拟模块（`settings` + `feature` + 多 `RenderPass` + 黑板联动 +
//! `extract_settings` + `on_submitted` + `resize_idle`），同时挂载核心常驻模拟特性，验证：
//! 1. 一功能跨多个 `RenderPassEvent` 投递多通道，且同注入点严格先特性后扩展；
//! 2. `extract_settings(&world)` 零修改驱动参数束即可同步扩展自定义 `Resource`；
//! 3. 特性在内部算法关闭态仍稳定向 `FrameBlackboard` 交出兜底绑定集，且宿主硬拒卸载与整包关闭；
//! 4. 扩展单件开关、总开关一键归零、同名热替换与一行卸载均零泄漏，并如实汇报到 `FrameTrace`；
//! 5. Bevy `World` 退出移出 `RenderFeatureHost` 时严格满足「全部扩展逆序 → 全部特性逆序」。

use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ash::vk::{self, Handle};
use bevy::prelude::{App, Resource, World};

use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::{BindingDesc, DescKind, DescSet, SetLayoutDesc};
use ash_render_core::core::pipeline::render_pack_lifecycle::RenderPackTier;
use ash_render_core::feature_pass::{
    ExtensionBlackboardValue, FeatureHostError, FeaturePrepareCtx, FeaturePrepareOutcome,
    FeatureResizeCtx, FeatureTier, FrameBlackboardInit, FrameTimingInfo, PassExecuteCtx,
    RenderFeature, RenderFeatureHost, RenderPass, RenderPassEvent, RenderPassQueue,
};
use ash_render_core::stats::frame_trace::{FrameTrace, TraceState};

static MOCK_AO_FALLBACK_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "mock_ao_fallback",
    &[BindingDesc::new(
        0,
        DescKind::SampledImage,
        vk::ShaderStageFlags::FRAGMENT,
    )],
);

// ==== 样板件 1：纯数据 Bevy Settings Resource（零 Vulkan 依赖） ====
#[derive(Resource, Clone, Copy, Debug)]
struct MockWeatherSettings {
    enabled: bool,
    wetness: f32,
    precip_active: bool,
}

impl Default for MockWeatherSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            wetness: 0.65,
            precip_active: true,
        }
    }
}

fn register_mock_weather_settings(app: &mut App) {
    app.init_resource::<MockWeatherSettings>();
}

// ==== 样板件 2：同 Feature 下跨两个注入点的独立 RenderPass ====
struct SurfaceWetnessPass;
impl RenderPass for SurfaceWetnessPass {
    fn id(&self) -> &'static str {
        "weather_surface_wetness"
    }
    fn label(&self) -> &'static str {
        "地表湿润修饰"
    }
    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::PreLighting
    }
    fn order(&self) -> i32 {
        -50 // 即使声明极小 order，同注入点仍必须排在 Feature 之后
    }
    fn execute(&self, _ctx: &PassExecuteCtx<'_>) {}
}

struct PrecipitationPass;
impl RenderPass for PrecipitationPass {
    fn id(&self) -> &'static str {
        "weather_precipitation"
    }
    fn label(&self) -> &'static str {
        "降水粒子绘制"
    }
    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::PostTransparent
    }
    fn execute(&self, _ctx: &PassExecuteCtx<'_>) {}
}

// ==== 样板件 3：Extension 层多通道 RenderFeature ====
struct MockWeatherFeature {
    version: u32,
    enabled: bool,
    settings: MockWeatherSettings,
    wetness_pass: SurfaceWetnessPass,
    precip_pass: PrecipitationPass,
    history_parity: usize,
    resizes: Arc<AtomicUsize>,
    submitted_slots: Arc<Mutex<Vec<usize>>>,
    drops: Arc<Mutex<Vec<&'static str>>>,
    drop_tag: &'static str,
}

impl Drop for MockWeatherFeature {
    fn drop(&mut self) {
        self.drops.lock().unwrap().push(self.drop_tag);
    }
}

impl RenderFeature for MockWeatherFeature {
    fn id(&self) -> &'static str {
        "mock_weather"
    }
    fn label(&self) -> &'static str {
        "模拟多通道天气"
    }
    fn tier(&self) -> FeatureTier {
        FeatureTier::Extension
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
    fn extract_settings(&mut self, world: &mut World) {
        if let Some(&s) = world.get_resource::<MockWeatherSettings>() {
            self.settings = s;
        }
    }
    fn resize_idle(&mut self, _rc: &FeatureResizeCtx<'_>) -> Result<()> {
        self.resizes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn prepare(
        &mut self,
        ctx: &mut FeaturePrepareCtx<'_>,
        queue: &mut RenderPassQueue,
    ) -> Result<FeaturePrepareOutcome> {
        if !self.settings.enabled {
            return Ok(FeaturePrepareOutcome::Disabled("天气参数关闭"));
        }
        // 通过扩展黑板槽位发布湿润强度供下游通道只读消费
        ctx.blackboard.publish_extension_slot(
            "weather_wetness",
            ExtensionBlackboardValue::Scalar(self.settings.wetness),
        );
        queue.enqueue(0, &self.wetness_pass);
        if self.settings.precip_active {
            queue.enqueue(1, &self.precip_pass);
        }
        Ok(FeaturePrepareOutcome::Active)
    }
    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        match pass_index {
            0 => Some(&self.wetness_pass),
            1 => Some(&self.precip_pass),
            _ => None,
        }
    }
    fn on_submitted(&mut self, slot: usize) {
        self.history_parity = (self.history_parity + 1) & 1;
        self.submitted_slots.lock().unwrap().push(slot);
    }
}

// ==== 模拟核心常驻特性 Feature（算法可关、包不可卸、必交兜底集） ====
#[derive(Resource, Clone, Copy)]
struct MockCoreFeatureSettings {
    algorithm_enabled: bool,
}

struct MockCoreFeaturePass;
impl RenderPass for MockCoreFeaturePass {
    fn id(&self) -> &'static str {
        "mock_ssao_main"
    }
    fn label(&self) -> &'static str {
        "模拟 SSAO"
    }
    fn event(&self) -> RenderPassEvent {
        RenderPassEvent::PreLighting
    }
    fn order(&self) -> i32 {
        200
    }
    fn execute(&self, _ctx: &PassExecuteCtx<'_>) {}
}

struct MockCoreFeature {
    algorithm_enabled: bool,
    pass: MockCoreFeaturePass,
    active_set: DescSet,
    fallback_set: DescSet,
    resizes: Arc<AtomicUsize>,
    drops: Arc<Mutex<Vec<&'static str>>>,
}

impl Drop for MockCoreFeature {
    fn drop(&mut self) {
        self.drops.lock().unwrap().push("mock_core_feature");
    }
}

impl RenderFeature for MockCoreFeature {
    fn id(&self) -> &'static str {
        "mock_ssao"
    }
    fn label(&self) -> &'static str {
        "模拟核心特性 SSAO"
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
    fn extract_settings(&mut self, world: &mut World) {
        if let Some(&s) = world.get_resource::<MockCoreFeatureSettings>() {
            self.algorithm_enabled = s.algorithm_enabled;
        }
    }
    fn resize_idle(&mut self, _rc: &FeatureResizeCtx<'_>) -> Result<()> {
        self.resizes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn prepare(
        &mut self,
        ctx: &mut FeaturePrepareCtx<'_>,
        queue: &mut RenderPassQueue,
    ) -> Result<FeaturePrepareOutcome> {
        if !self.algorithm_enabled {
            // 核心特性算法关闭时仍必须向黑板交出兜底绑定集，保证延迟合成管线布局恒定
            ctx.blackboard.feature.ssao_set = Some(self.fallback_set);
            return Ok(FeaturePrepareOutcome::Disabled("算法开关关"));
        }
        ctx.blackboard.feature.ssao_set = Some(self.active_set);
        queue.enqueue_single(&self.pass);
        Ok(FeaturePrepareOutcome::Active)
    }
    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        (pass_index == 0).then_some(&self.pass)
    }
}

#[test]
fn multi_pass_extension_template_end_to_end_with_core_feature_guardrails() {
    let mut app = App::new();
    register_mock_weather_settings(&mut app);
    app.insert_resource(MockCoreFeatureSettings {
        algorithm_enabled: true,
    });

    let active_ao = DescSet::new(&MOCK_AO_FALLBACK_DESC, vk::DescriptorSet::from_raw(0x101));
    let fallback_ao = DescSet::new(&MOCK_AO_FALLBACK_DESC, vk::DescriptorSet::from_raw(0x1FF));
    let feature_resizes = Arc::new(AtomicUsize::new(0));
    let weather_resizes = Arc::new(AtomicUsize::new(0));
    let weather_submitted = Arc::new(Mutex::new(Vec::new()));
    let drops = Arc::new(Mutex::new(Vec::new()));

    let mut host = RenderFeatureHost::default();
    // 故意先挂 Extension 再挂 Feature，检验队列排序与退出析构均按层级守恒
    host.register(Box::new(MockWeatherFeature {
        version: 1,
        enabled: true,
        settings: MockWeatherSettings::default(),
        wetness_pass: SurfaceWetnessPass,
        precip_pass: PrecipitationPass,
        history_parity: 0,
        resizes: Arc::clone(&weather_resizes),
        submitted_slots: Arc::clone(&weather_submitted),
        drops: Arc::clone(&drops),
        drop_tag: "weather_v1",
    }))
    .unwrap();
    host.register(Box::new(MockCoreFeature {
        algorithm_enabled: true,
        pass: MockCoreFeaturePass,
        active_set: active_ao,
        fallback_set: fallback_ao,
        resizes: Arc::clone(&feature_resizes),
        drops: Arc::clone(&drops),
    }))
    .unwrap();

    // 1. 首帧全开：同步 World Settings → prepare → 多注入点严格先特性后扩展 → on_submitted → FrameTrace
    host.extract_all_settings(app.world_mut());
    host.begin_frame(FrameBlackboardInit {
        timing: FrameTimingInfo {
            slot: 0,
            extent: vk::Extent2D {
                width: 1600,
                height: 900,
            },
            time_secs: 1.0,
            dt_secs: 0.016,
        },
        ..FrameBlackboardInit::default()
    });
    host.prepare_all_headless().unwrap();

    assert_eq!(host.blackboard().feature.ssao_set, Some(active_ao));
    assert_eq!(
        host.blackboard().extension_scalar("weather_wetness"),
        Some(0.65)
    );
    assert_eq!(
        host.queued_passes_for(RenderPassEvent::PreLighting),
        vec![
            ("mock_ssao", "mock_ssao_main"),
            ("mock_weather", "weather_surface_wetness"),
        ]
    );
    assert_eq!(
        host.queued_passes_for(RenderPassEvent::PostTransparent),
        vec![("mock_weather", "weather_precipitation")]
    );
    assert!(!host.has_active_passes(RenderPassEvent::AfterPostLdr));

    let mut trace = FrameTrace::default();
    trace.begin_frame();
    host.write_trace(&mut trace);
    assert_eq!(trace.feature_passes().len(), 2);
    assert_eq!(trace.feature_passes()[0].tier, RenderPackTier::Feature);
    assert_eq!(trace.feature_passes()[0].pass_count, 1);
    assert_eq!(trace.feature_passes()[0].state, TraceState::Recorded);
    assert_eq!(trace.feature_passes()[1].tier, RenderPackTier::Extension);
    assert_eq!(trace.feature_passes()[1].pass_count, 2);
    assert_eq!(trace.feature_passes()[1].state, TraceState::Recorded);

    host.on_submitted_all(0);
    assert_eq!(*weather_submitted.lock().unwrap(), vec![0]);
    assert_eq!(host.feature::<MockWeatherFeature>().unwrap().history_parity, 1);

    // 2. 缩窗统一驱动特性 + 扩展
    let resized = host
        .resize_all_headless(vk::Extent2D {
            width: 1920,
            height: 1080,
        })
        .unwrap();
    assert_eq!(resized, (1, 1));
    assert_eq!(feature_resizes.load(Ordering::SeqCst), 1);
    assert_eq!(weather_resizes.load(Ordering::SeqCst), 1);

    // 3. 特性算法开关关 + 扩展参数关降水 → 特性交兜底白图、扩展仅挂 1 Pass
    app.world_mut()
        .resource_mut::<MockCoreFeatureSettings>()
        .algorithm_enabled = false;
    app.world_mut()
        .resource_mut::<MockWeatherSettings>()
        .precip_active = false;
    host.extract_all_settings(app.world_mut());
    host.begin_frame(FrameBlackboardInit::default());
    host.prepare_all_headless().unwrap();

    assert_eq!(host.blackboard().feature.ssao_set, Some(fallback_ao));
    assert_eq!(
        host.queued_passes_for(RenderPassEvent::PreLighting),
        vec![("mock_weather", "weather_surface_wetness")]
    );
    assert!(!host.has_active_passes(RenderPassEvent::PostTransparent));

    // 4. 扩展总开关一键归零：扩展零备料零通道，特性仍正常交兜底集
    host.set_extensions_enabled(false);
    host.begin_frame(FrameBlackboardInit::default());
    host.prepare_all_headless().unwrap();
    assert_eq!(host.blackboard().feature.ssao_set, Some(fallback_ao));
    assert!(!host.has_active_passes(RenderPassEvent::PreLighting));
    trace.begin_frame();
    host.write_trace(&mut trace);
    assert_eq!(trace.feature_passes()[1].state, TraceState::Disabled);
    assert_eq!(trace.feature_passes()[1].reason, Some("扩展总开关关"));

    // 5. 特性护栏拒绝卸载与整包关闭；扩展支持同名热替换并立即释放 v1
    assert!(matches!(
        host.unregister("mock_ssao"),
        Err(FeatureHostError::CoreFeatureProtected { .. })
    ));
    assert!(matches!(
        host.set_enabled("mock_ssao", false),
        Err(FeatureHostError::CoreFeatureProtected { .. })
    ));
    host.register(Box::new(MockWeatherFeature {
        version: 2,
        enabled: true,
        settings: MockWeatherSettings::default(),
        wetness_pass: SurfaceWetnessPass,
        precip_pass: PrecipitationPass,
        history_parity: 0,
        resizes: Arc::clone(&weather_resizes),
        submitted_slots: Arc::clone(&weather_submitted),
        drops: Arc::clone(&drops),
        drop_tag: "weather_v2",
    }))
    .unwrap();
    assert_eq!(host.feature::<MockWeatherFeature>().unwrap().version, 2);
    assert_eq!(*drops.lock().unwrap(), vec!["weather_v1"]);

    // 6. 挂进 World 并在退出时移出 RenderFeatureHost：严格先拆扩展 v2，再拆核心特性
    app.world_mut().insert_resource(host);
    assert!(app
        .world_mut()
        .remove_resource::<RenderFeatureHost>()
        .is_some());
    assert_eq!(
        *drops.lock().unwrap(),
        vec!["weather_v1", "weather_v2", "mock_core_feature"]
    );
}
