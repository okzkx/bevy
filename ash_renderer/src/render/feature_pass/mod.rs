//! 独立渲染功能与通道标准范式（类似 Unity URP `ScriptableRendererFeature` + `ScriptableRenderPass`）。
//!
//! 分层与依赖红线：
//! - 本模块仅依赖 `core`、`resident`、`stats`，不反向依赖 `passes`、`frame`、`effects` 或 `registry`；
//! - **衣物层（`FeatureTier::Clothes`）**：100% 采用本范式，在 `render/effects/` 内以 6 件套独立模块落地，
//!   支持单件开关、总开关一键归零、一行挂载与卸载；
//! - **皮肤层（`FeatureTier::Skin`）**：复用同一套范式，由托管器硬锁为核心常驻不可整包关闭或卸载，
//!   内部算法关闭时必须经 [`FrameBlackboard`] 交付标准兜底绑定集；
//! - **骨架层**：刻意保持紧耦合直调，不套用本范式。

mod feature_tier;
mod frame_blackboard;
mod render_feature;
mod render_feature_host;
#[cfg(test)]
mod render_feature_host_tests;
mod render_pass;
mod render_pass_event;

pub use self::feature_tier::FeatureTier;
pub use self::frame_blackboard::{
    ClothesBlackboardValue, FrameBlackboard, FrameBlackboardInit, FrameCameraInfo, FrameCoreSets,
    FrameCoreTargets, FrameSceneInfo, FrameSunInfo, FrameTimingInfo, SkinBlackboardOutputs,
};
pub use self::render_feature::{
    FeatureCreateCtx, FeaturePrepareCtx, FeaturePrepareOutcome, FeatureResizeCtx, RenderFeature,
};
pub use self::render_feature_host::{FeatureHostError, FeatureSummary, RenderFeatureHost};
pub use self::render_pass::{PassExecuteCtx, QueuedPass, RenderPass, RenderPassQueue};
pub use self::render_pass_event::RenderPassEvent;
