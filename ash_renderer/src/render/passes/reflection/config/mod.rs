//! 屏幕空间反射配置层：设置真源（[`ReflectionSettings`]）与 UI/BRP 共享范围（[`SSR_PARAM_RANGES`]）。

pub(crate) mod settings;

pub use settings::{ReflectionSettings, SsrParamRanges, SSR_PARAM_RANGES};
