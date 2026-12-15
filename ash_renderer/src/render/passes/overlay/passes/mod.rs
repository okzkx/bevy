//! overlay 录制层：`OverlayPipeline` 与 `UiDraw` / `UiPaint` / `UiDrawCall`。

pub(crate) mod overlay_pipeline;

pub(crate) use self::overlay_pipeline::{OverlayPipeline, OVERLAY_PIPELINE};
pub use self::overlay_pipeline::{UiDraw, UiDrawCall, UiPaint};
