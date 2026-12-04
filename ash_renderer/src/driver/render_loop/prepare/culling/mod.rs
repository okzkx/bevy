//! 剔除链的帧侧单元：视锥剔除（FrustumCullInput + create_frustum_cull_draw）与
//! Hi-Z 遮挡剔除（OcclusionInput + OcclusionGate 跳变闸门 + OcclusionVerdict 判据 +
//! create_occlusion_draw）。compute 录制在 [`crate::render::passes::visibility`]。

mod frustum;
mod occlusion;

pub(crate) use self::frustum::{create_frustum_cull_draw, FrustumCullInput};
pub(crate) use self::occlusion::{create_occlusion_draw, OcclusionGate, OcclusionInput};
