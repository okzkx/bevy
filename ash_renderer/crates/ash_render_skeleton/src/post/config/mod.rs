//! 后处理参数配置层：Bloom / Exposure / SMAA / ColorScope / ColorGrading / AutoWB / TOD 与范围唯一真源。

pub mod auto_wb;
pub mod bloom;
pub mod color_grading;
pub mod color_scope;
pub mod exposure;
pub mod presets;
pub mod ranges;
pub mod smaa;
pub mod tod_grade;

pub use self::auto_wb::{
    estimate_cbcr, mood_gate, smooth_gain, target_wb_gain, AutoWbState, AutoWhiteBalanceSettings,
    LUMA_W, REFERENCE_WHITE_KELVIN,
};
pub use self::bloom::{
    pack_bloom_params, BloomParamsData, BloomSettings, TonemapCurve, BLOOM_LEVELS,
    BLOOM_PARAMS_SIZE,
};
pub use self::color_grading::{
    build_params as build_color_grading_params, pack_color_grading_params, resolve_effective,
    ColorGradingParamsData, ColorGradingSettings, EffectiveGrading, COLOR_GRADING_PARAMS_SIZE,
};
pub use self::presets::{GradingPreset, PRESETS as GRADING_PRESETS};
pub use self::color_scope::{
    color_scope_groups, ColorScopeCounts, ColorScopeDomain, ColorScopeRatios, ColorScopeSettings,
    ColorScopeSnapshot, COLOR_SCOPE_AXIS_MIN_EV, COLOR_SCOPE_AXIS_SPAN_EV, COLOR_SCOPE_BINS_BYTES,
    COLOR_SCOPE_BINS_U32, COLOR_SCOPE_CBCR_EDGE, COLOR_SCOPE_CBCR_U32, COLOR_SCOPE_DOMAIN_U32,
    COLOR_SCOPE_HEADER_FRAME, COLOR_SCOPE_HEADER_HEIGHT, COLOR_SCOPE_HEADER_U32,
    COLOR_SCOPE_HEADER_WIDTH, COLOR_SCOPE_MAGIC, COLOR_SCOPE_PUSH_BYTES, COLOR_SCOPE_STRIDE,
};
pub use self::exposure::{
    measure_groups, neutral_state_bytes, pack_exposure_params, ExposureMode, ExposureParamsData,
    ExposureSettings, EXPOSURE_MEASURE_BYTES, EXPOSURE_PARAMS_SIZE, EXPOSURE_STATE_BYTES,
    EXPOSURE_TILES_X, EXPOSURE_TILES_Y, EXPOSURE_TILE_COUNT,
};
pub use self::ranges::{PostParamRanges, POST_PARAM_RANGES};
pub use self::smaa::{pack_smaa_info, SmaaSettings, SMAA_INFO_SIZE};
pub use self::tod_grade::{
    sky_openness_to_outdoor_target, TodGradeOutput, TodGradeSettings, TodGradeState, TodKeyframe,
    DEFAULT_KEYFRAMES, TOD_INDOOR_SKY_HIGH, TOD_INDOOR_SKY_LOW, TOD_OUTDOOR_SMOOTH_RATE,
};
