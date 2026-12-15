//! 阴影配置层：参数真源、四档画质画像与四级联光空间拟合。

pub mod cascades;
pub mod quality;
pub mod settings;

pub use self::cascades::{
    cascade_matrices, CascadeFit, ShadowCascadeInput, ShadowCascades, SHADOW_CASCADES,
    SHADOW_FAR_MAP_SIZE, SHADOW_MAP_SIZE,
};
pub use self::quality::ShadowQualityPreset;
pub use self::settings::{
    ShadowBackend, ShadowDebugMode, ShadowParamRanges, ShadowQuality, ShadowSettings,
    SHADOW_PARAM_RANGES,
};
