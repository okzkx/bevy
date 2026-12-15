//! SSAO 配置层：设置真源（[`SsaoSettings`]）、参数范围真源与原子补丁校验。

pub(crate) mod settings;

pub use settings::{SsaoSettings, SsaoSettingsPatch, SSAO_PARAM_RANGES};
