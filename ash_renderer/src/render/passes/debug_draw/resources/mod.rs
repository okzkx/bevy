//! 3D 调试绘制与选中描边 GPU 资源子模块。

pub(crate) mod debug_line_ring;
pub(crate) mod outline_targets;

pub(crate) use self::debug_line_ring::DebugLineRing;
pub(crate) use self::outline_targets::{OutlineTargets, OUTLINE_MASK_FORMAT, OUTLINE_MASK_SET_DESC};
