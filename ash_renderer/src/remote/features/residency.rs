//! 驻留管理器读数与设置方法族：`residency_stats` 做预算/实占/请求/淘汰的聚合
//! 读数加逐资产清单（驻留态/距离/引用行数），`residency_set` 写开关/预算/请求
//! 半径。只读驻留账/只写设置，读数不回灌绘制决策。
//!
//! 读数时点：residency_tick 在 Last（先于上传），handler 在 RemoteLast——读数 =
//! 本帧 tick 之后的快照（没有 GPU 标记那种两帧滞后）。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use crate::{
    render::MeshPool,
    scene::{
        apply_residency_settings, collect_mesh_residency_rows, AssetInvalidations, InstanceLedger,
        ResidencySettings, ResidencySettingsUpdate, ResidencyStats,
    },
};

use crate::remote::common::{
    cpu_reference::no_camera,
    params::{invalid_params, parse_params, res, res_mut},
};

/// `ash_renderer/residency_stats`：驻留读数（只读）。聚合段 = 预算/实占/
/// 请求/冷却/淘汰累计；资产段 = 逐 mesh 身份的驻留态与最近引用距离。
///
/// # Errors
/// 相机缺席（距离读数无法计算）。
#[system]
pub(crate) fn residency_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let cam_pos = world
        .query_filtered::<&GlobalTransform, With<Camera>>()
        .single(world)
        .map_err(|_| no_camera("距离读数无法计算"))?
        .translation();
    let stats = res::<ResidencyStats>(world)?;
    let settings = res::<ResidencySettings>(world)?;
    let rows: Vec<Value> = collect_mesh_residency_rows(
        res::<InstanceLedger>(world)?,
        res::<MeshPool>(world)?,
        res::<AssetInvalidations>(world)?,
        cam_pos,
    )
    .into_iter()
    .map(|row| {
        json!({
            "mesh": row.mesh.to_string(),
            "resident": row.resident,
            "min_dist": row.min_dist,
            "rows": row.rows,
            "invalidating": row.invalidating,
        })
    })
    .collect();
    Ok(json!({
        "enabled": stats.enabled,
        "budget_mesh_bytes": stats.budget_mesh_bytes,
        "used_mesh_bytes": stats.used_mesh_bytes,
        "resident_meshes": stats.resident_meshes,
        "resident_images": stats.resident_images,
        "requested": stats.requested,
        "cooling": stats.cooling,
        "ejected_total": stats.ejected_total,
        "requested_rows_total": stats.requested_rows_total,
        "ejected_last": stats.ejected_last,
        "requested_rows_last": stats.requested_rows_last,
        "over_budget": stats.over_budget,
        "rows": stats.rows,
        "fine": {
            "fine_grained": stats.fine_grained,
            "budget_image_bytes": stats.budget_image_bytes,
            "used_image_bytes": stats.used_image_bytes,
            "over_budget_image": stats.over_budget_image,
            "lod_levels_resident": stats.lod_levels_resident,
            "lod_levels_ejected_total": stats.lod_levels_ejected_total,
            "floor_anchor": stats.floor_anchor,
            "floor_groups_resident": stats.floor_groups_resident,
        },
        "settings": {
            "request_radius": settings.request_radius,
            "eject_cooldown_frames": settings.eject_cooldown_frames,
        },
        "assets": rows,
    }))
}

/// `ash_renderer/residency_set` 参数：逐项可选（缺省 = 不动）。
#[derive(serde::Deserialize)]
struct ResidencySetParams {
    #[serde(default)]
    enabled: Option<bool>,
    /// mesh 驻留预算（字节；0 = 不设限 = 全常驻口径）。
    #[serde(default)]
    budget_mesh_bytes: Option<u64>,
    #[serde(default)]
    request_radius: Option<f32>,
    #[serde(default)]
    eject_cooldown_frames: Option<u32>,
    #[serde(default)]
    budget_image_bytes: Option<u64>,
    #[serde(default)]
    fine_grained: Option<bool>,
    /// 低保真保底锚：true = 组行可绘锚迁到最粗变体档（保底常驻、基准按需）；
    /// false = 基准锚。
    #[serde(default)]
    floor_anchor: Option<bool>,
}

/// `ash_renderer/residency_set`：写驻留管理器设置（开关/预算/请求半径/冷却窗/
/// 细粒度/保底锚）。返回写入后的状态。
///
/// # Errors
/// 参数缺失/类型错/request_radius 非有限正数。
#[system]
pub(crate) fn residency_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: ResidencySetParams = parse_params(params, "params 缺失：需要对象（各项可选）")?;
    let mut settings = res_mut::<ResidencySettings>(world)?;
    apply_residency_settings(
        &mut settings,
        ResidencySettingsUpdate {
            enabled: p.enabled,
            budget_mesh_bytes: p.budget_mesh_bytes,
            request_radius: p.request_radius,
            eject_cooldown_frames: p.eject_cooldown_frames,
            budget_image_bytes: p.budget_image_bytes,
            fine_grained: p.fine_grained,
            floor_anchor: p.floor_anchor,
        },
    )
    .map_err(invalid_params)?;
    Ok(json!({
        "enabled": settings.enabled,
        "budget_mesh_bytes": settings.budget_mesh_bytes,
        "request_radius": settings.request_radius,
        "eject_cooldown_frames": settings.eject_cooldown_frames,
        "budget_image_bytes": settings.budget_image_bytes,
        "fine_grained": settings.fine_grained,
        "floor_anchor": settings.floor_anchor,
    }))
}
