use bevy::prelude::*;

/// 一次 Transform 修改；旋转以度数输入，并按 YXZ 顺序转换。
#[derive(Clone, Debug, Default)]
pub struct TransformEdit {
    pub translation: Option<Vec3>,
    pub rotation_euler_deg: Option<Vec3>,
    pub scale: Option<Vec3>,
}
