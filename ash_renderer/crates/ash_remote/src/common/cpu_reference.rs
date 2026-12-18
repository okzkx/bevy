//! 读数对照方法的 CPU 参照公共件：主相机矩阵。相机缺席或不唯一回 COMPONENT_ERROR，
//! 不 panic。

use bevy::{
    camera::{Camera, Projection},
    prelude::*,
};
use bevy_remote::BrpError;

/// 场景无唯一相机的统一错误；`consequence` 写明哪项读数因此算不出。
pub(crate) fn no_camera(consequence: &str) -> BrpError {
    BrpError::component_error(format!("World 里没有相机——{consequence}"))
}

/// 主相机 view_proj（clip_from_view × view_from_world，与 draw_frame 同一乘序），
/// 供 CPU 参照现算视锥/投屏。相机缺席或不唯一回 [`no_camera`]。
pub(crate) fn brp_view_proj(world: &mut World, consequence: &str) -> Result<Mat4, BrpError> {
    let mut cameras = world.query_filtered::<(&Projection, &GlobalTransform), With<Camera>>();
    let (projection, global) = cameras.single(world).map_err(|_| no_camera(consequence))?;
    Ok(projection.get_clip_from_view() * global.affine().inverse())
}
