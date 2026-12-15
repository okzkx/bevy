//! LOD 读数与开关方法族：`lod_census`、`lod_set_enabled`、`lod_set_params`。
//! GPU 档位环读回、选档计算与参数校验收在 `render::passes::visibility::visibility_port`，
//! 本文件只负责收集场景参照与 JSON 协议壳。

use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use ash_macros::system;

use crate::{
    render::{
        visibility_port::{apply_lod_params, read_lod_census, LodCensusInput},
        LodSettings, MeshPool,
    },
    scene::{InstanceLedger, LodGroups},
};

use crate::remote::common::{
    cpu_reference::brp_view_proj,
    params::{parse_enabled, parse_params, port_err, res, res_mut},
};

/// `ash_renderer/lod_census`：LOD 档位对照（只读）。返回开关状态、判据参数、
/// dispatch 上界、档位分布（GPU 两帧前读数）、逐实例 GPU/CPU 档位与不一致清单。
#[system]
pub(crate) fn lod_census(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let view_proj = brp_view_proj(world, "投屏参照无法计算")?;
    let pool = res::<MeshPool>(world)?;
    let lod_groups = res::<LodGroups>(world)?;

    let mut meta: Vec<(Entity, u32, bool)> = Vec::new();
    let mut inputs: Vec<LodCensusInput> = Vec::new();
    for (entity, row) in res::<InstanceLedger>(world)?.rows() {
        let Some(slot) = row.instance_slot else {
            continue;
        };
        let Some(mesh_slot) = pool.resident(row.mesh.id()) else {
            continue;
        };
        let in_group = lod_groups.levels_of(row.mesh.id()).is_some();
        meta.push((entity, slot, in_group));
        inputs.push(LodCensusInput {
            slot,
            model: row.model,
            local_aabb: mesh_slot.local_aabb,
        });
    }

    let snap = read_lod_census(world, &view_proj, &inputs).map_err(port_err)?;
    let mut mismatches = Vec::new();
    let mut rows = Vec::with_capacity(meta.len());
    for ((entity, slot, in_group), row) in meta.into_iter().zip(snap.rows) {
        if row.gpu != row.cpu {
            mismatches.push(json!({
                "entity": format!("{entity:?}"),
                "slot": slot,
                "gpu": row.gpu,
                "cpu": row.cpu,
                "size_px": row.size_px,
            }));
        }
        rows.push(json!({
            "entity": format!("{entity:?}"),
            "slot": slot,
            "gpu": row.gpu,
            "cpu": row.cpu,
            "raw": row.raw,
            "size_px": row.size_px,
            "in_group": in_group,
        }));
    }

    Ok(json!({
        "enabled": snap.enabled,
        "threshold_px": snap.threshold_px,
        "hysteresis": snap.hysteresis,
        "bound": snap.bound,
        "marks_frame": snap.marks_frame,
        "staleness_note": "GPU 档位 = marks_frame 槽两帧前 compute 输出；对照前提 = 相机与变换自标记产生以来未变（静止 ≥3 帧）",
        "level_counts": snap.level_counts,
        "rows_compared": rows.len(),
        "mismatches": mismatches,
        "rows": rows,
    }))
}

/// `ash_renderer/lod_set_enabled`：写 LOD 开关（true = 选档 dispatch，
/// false = host 把档位环填成 0 最细档）。返回写入后的状态。
#[system]
pub(crate) fn lod_set_enabled(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let enabled = parse_enabled(params)?;
    res_mut::<LodSettings>(world)?.enabled = enabled;
    Ok(json!({ "enabled": enabled }))
}

/// `ash_renderer/lod_set_params` 参数：逐项可选（缺省 = 不动）。
#[derive(serde::Deserialize)]
struct SetParams {
    #[serde(default)]
    threshold_px: Option<f32>,
    #[serde(default)]
    hysteresis: Option<f32>,
}

/// `ash_renderer/lod_set_params`：写判据参数（阈值/迟滞，随 push 常量每帧送进
/// compute，供 A/B 与灵敏度扫描）。返回写入后的状态。
#[system]
pub(crate) fn lod_set_params(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SetParams = parse_params(
        params,
        "params 缺失：需要对象（threshold_px/hysteresis 可选）",
    )?;
    let settings = apply_lod_params(world, p.threshold_px, p.hysteresis).map_err(port_err)?;
    Ok(json!({
        "threshold_px": settings.threshold_px,
        "hysteresis": settings.hysteresis,
        "enabled": settings.enabled,
    }))
}
