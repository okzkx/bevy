//! overlay 录制层：`OverlayPipeline` 与 `UiDraw` / `UiPaint` / `UiDrawCall`。

pub(crate) mod overlay_pipeline;

pub(crate) use self::overlay_pipeline::OverlayPipeline;
pub use self::overlay_pipeline::{UiDraw, UiDrawCall, UiPaint, OVERLAY_PIPELINE};
