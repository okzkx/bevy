//! GI 配置层：设置真源与唯一范围表、四档画质画像、门控状态机与级联体积几何。

pub mod gate;
pub mod quality;
pub mod settings;
pub mod volume;

pub use gate::{
    emissive_incremental_enabled, evaluate_env_change, gi_gate_config, patch_incremental_enabled,
    step_gi_gate, GiEnvKey, GiGateConfig, GiGateSnapshot, GiGateState, GiGateTier,
    GiResponseInput, GiResponseOutput, GiResponseState, GiSettingsKey, GiStaticSignals, EVICT_AGE,
    STATIC_FRAMES_TO_FREEZE, STRONG_BOOST_FRAMES, UPDATE_MAX,
};
pub use quality::GiQuality;
pub use settings::{GiSettings, GI_PARAM_RANGES};
pub use volume::SurfaceCacheConfig;
