//! 透明层资源层：每帧槽透明索引列表、深度键、间接命令环与显存计数（`DeviceStorage`）。

pub mod transparent_targets;

pub use self::transparent_targets::{TransparentTargets, TRANSPARENT_SET_DESC};
