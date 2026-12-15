//! 程序化天空配置层：物理参数真源（[`SkySettings`]）与 UI/BRP 共享参数范围（[`SKY_PARAM_RANGES`]）。

pub(crate) mod settings;

pub use settings::{SkyParamRanges, SkySettings, SKY_PARAM_RANGES};
