//! 后处理：HDR → Bloom → tonemap 到 LDR → SMAA → swapchain。
//!
//! 自动曝光（[`exposure`]）挂在显示段：它读 HDR、写全帧曝光倍数，由 tonemap 乘上，
//! 与 SCGI/IBL 的物理量无关。

pub(crate) mod bloom;
pub(crate) mod color_grading;
pub(crate) mod color_scope;
pub mod color_scope_port;
pub(crate) mod exposure;
pub(crate) mod post_chain;
pub mod post_gpu;
pub(crate) mod present_tonemap_pipeline;
pub(crate) mod smaa;
pub(crate) mod tod_grade;

pub use self::color_scope_port::{
    apply_color_scope_settings, read_color_scope_snapshot, ColorScopeGetParams, ColorScopeSetParams,
};
pub use self::post_gpu::{read_exposure_state, PostGpu, PostStage};
