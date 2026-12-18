//! 阴影配置层：参数真源、四档画质画像与四级联光空间拟合。

pub mod cascades;
pub mod quality;
pub mod settings;

pub use self::cascades::{
    cascade_matrices, CascadeFit, ShadowCascadeInput, ShadowCascades, SHADOW_CASCADES,
};
pub use self::quality::ShadowQualityPreset;
pub use self::settings::{
    ShadowBackend, ShadowDebugMode, ShadowQuality, ShadowSettings, SHADOW_PARAM_RANGES,
};
