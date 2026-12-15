//! IBL 配置与烘焙规划层：宿主设置真源（[`IblSettings`]）、参数范围真源与烘焙计划。

pub(crate) mod bake_plan;
pub(crate) mod settings;

pub use bake_plan::{IblBakeInput, IblBakePlan};
pub use settings::{
    IblParamRanges, IblSettings, IBL_MODE_PROBE16, IBL_MODE_SH_L2, IBL_PARAM_RANGES,
};
