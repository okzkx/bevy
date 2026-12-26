//! Transform 编辑与欧拉角换算：由 BRP 与场景生成共用。

use bevy::{math::EulerRot, prelude::*};

use super::scene_op_error::TransformEditError;

/// 一次 Transform 修改；旋转以度数输入，并按 YXZ 顺序转换。
#[derive(Clone, Debug, Default)]
pub struct TransformEdit {
    pub translation: Option<Vec3>,
    pub rotation_euler_deg: Option<Vec3>,
    pub scale: Option<Vec3>,
}

/// 仅覆盖 Some 指定的字段；目标须存在且包含 `Transform`，且全部数值分量须为有限数。
pub fn apply_transform_edit(
    world: &mut World,
    entity: Entity,
    edit: TransformEdit,
) -> Result<(), TransformEditError> {
    if edit.translation.is_some_and(|v| !v.is_finite()) {
        return Err(TransformEditError::InvalidParams(
            "translation 必须为有限三维向量",
        ));
    }
    if edit.rotation_euler_deg.is_some_and(|v| !v.is_finite()) {
        return Err(TransformEditError::InvalidParams(
            "rotation_euler_deg 必须为有限三维向量",
        ));
    }
    if edit.scale.is_some_and(|v| !v.is_finite()) {
        return Err(TransformEditError::InvalidParams(
            "scale 必须为有限三维向量",
        ));
    }
    world
        .get_entity(entity)
        .map_err(|_| TransformEditError::EntityMissing)?;
    let mut t = world
        .get_mut::<Transform>(entity)
        .ok_or(TransformEditError::TransformMissing)?;
    if let Some(v) = edit.translation {
        t.translation = v;
    }
    if let Some(e) = edit.rotation_euler_deg {
        t.rotation = euler_deg_yxz(e);
    }
    if let Some(s) = edit.scale {
        t.scale = s;
    }
    Ok(())
}

/// 度数欧拉角 → 四元数（YXZ 顺序）；Transform 编辑与测试体生成共用同一口径。
pub fn euler_deg_yxz(e: Vec3) -> Quat {
    Quat::from_euler(
        EulerRot::YXZ,
        e.x.to_radians(),
        e.y.to_radians(),
        e.z.to_radians(),
    )
}
