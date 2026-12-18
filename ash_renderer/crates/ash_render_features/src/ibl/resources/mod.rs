//! IBL 资源层：描述符集布局、进程级图像/缓冲目标与诊断回读。

pub(crate) mod layouts;
pub(crate) mod readback;
pub(crate) mod targets;

pub(crate) use layouts::{
    IblDescriptorSets, IblLayouts, IBL_CAPTURE_SET_DESC, IBL_DFG_SET_DESC,
    IBL_GLOBAL_PROBE_SET_DESC, IBL_PREFILTER_SET_DESC, IBL_SET_DESC, IBL_SH_CHECK_SET_DESC,
    IBL_SH_PROJECT_SET_DESC, IBL_SH_REDUCE_SET_DESC,
};
pub(crate) use targets::{
    IblTargets, CUBE_LAYERS, DFG_LUT_SIZE, IBL_CUBE_SIZE, IBL_MAX_MIP,
};
pub use targets::{
    IBL_CUBE_MIPS, IBL_PROBE_BUCKETS, IBL_PROBE_BUFFER_SIZE, IBL_PROBE_RESOLUTION,
    IBL_SH_BUFFER_SIZE, IBL_STATS_BUFFER_SIZE, IBL_STATS_FLOATS,
};
