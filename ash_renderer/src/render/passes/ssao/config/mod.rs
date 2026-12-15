//! SSAO 配置层：设置真源（[`SsaoSettings`]）、参数范围真源与原子补丁校验。

pub(crate) mod settings;

pub use settings::{
    SsaoParamRanges, SsaoSettings, SsaoSettingsPatch, SSAO_PARAM_RANGES, SSAO_STEPS_RANGE,
    SSAO_UI_BIAS_RANGE, SSAO_UI_INTENSITY_RANGE, SSAO_UI_RADIUS_RANGE,
};
