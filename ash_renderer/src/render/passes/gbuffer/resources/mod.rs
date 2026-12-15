//! G-buffer 资源层：四色 MRT 附件、HDR 中间目标与进程级静态采样器/描述符池复用。

pub mod gbuffer_targets;

pub use self::gbuffer_targets::{
    GBufferTargets, ALBEDO_FORMAT, EMISSIVE_FORMAT, MATPARAM_FORMAT, NORMAL_FORMAT,
};
