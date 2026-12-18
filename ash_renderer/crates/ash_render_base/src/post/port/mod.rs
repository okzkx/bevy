//! 后处理全链强类型控制面（零 `serde_json`）：全部参数全量校验后原子提交。

pub mod bloom_port;
pub mod color_grading_port;
pub mod color_scope_port;
pub mod exposure_port;
pub mod smaa_port;

pub use self::bloom_port::{apply_bloom_settings, BloomSetParams, BloomSetResult};
pub use self::color_grading_port::{
    apply_auto_wb_settings, apply_color_grading_settings, apply_tod_grade_settings,
    list_grading_presets, read_auto_wb_snapshot, read_color_grading_settings,
    read_tod_grade_snapshot, AutoWbPatch, AutoWbSnapshot, ColorGradingSetParams, TodGradeSnapshot,
    TodKeyframePatch, TodPatch,
};
pub use self::color_scope_port::{
    apply_color_scope_settings, read_color_scope_snapshot, ColorScopeDomainSnapshot,
    ColorScopeGetParams, ColorScopeReadSnapshot, ColorScopeSetParams, ColorScopeSetResult,
};
pub use self::exposure_port::{
    apply_exposure_settings, read_exposure_snapshot, read_exposure_state, ExposureSetParams,
    ExposureSetResult, ExposureSnapshot, ExposureStateReading,
};
pub use self::smaa_port::{apply_smaa_settings, readback_ldr_frame, LdrFrameReadback, SmaaSetResult};
