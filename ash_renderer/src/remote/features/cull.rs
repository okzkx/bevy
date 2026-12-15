//! 剔除读数与开关方法族：`cull_stats`、`cull_set_enabled`、`occlusion_set_enabled`、
//! `hiz_census`、`occlusion_probe`。GPU 标记环与 Hi-Z 金字塔读回全部收在
//! `render::passes::visibility::visibility_port`，本文件只负责收集场景参照与 JSON 协议壳。

use bevy::{prelude::*, remote::BrpResult};
use serde_json::{json, Value};

use ash_macros::system;

use crate::{
    render::{
        conservative_world_aabb,
        visibility_port::{
            aabb_visible, frustum_planes, probe_occlusion_entries, read_cull_and_occlusion_marks,
            read_hiz_census, OcclusionProbeInput, OcclusionProbeOutput,
        },
        CullSettings, MeshPool, OcclusionSettings,
    },
    scene::InstanceLedger,
};

use crate::remote::common::{
    cpu_reference::brp_view_proj,
    params::{parse_enabled, parse_params, port_err, res, res_mut},
};

/// `ash_renderer/cull_stats`：剔除读数对照（只读）。返回开关状态、dispatch
/// 上界、GPU/CPU 两列逐实体可见性与不一致清单。
#[system]
pub(crate) fn cull_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let view_proj = brp_view_proj(world, "CPU 参照无法提取视锥")?;
    let planes = frustum_planes(&view_proj);

    let pool = res::<MeshPool>(world)?;
    let mut reference: Vec<(Entity, u32, bool)> = Vec::new();
    for (entity, row) in res::<InstanceLedger>(world)?.rows() {
        let Some(slot) = row.instance_slot else {
            continue;
        };
        let Some(mesh_slot) = pool.resident(row.mesh.id()) else {
            continue;
        };
        let (wmin, wmax) =
            conservative_world_aabb(&row.model, mesh_slot.local_aabb.0, mesh_slot.local_aabb.1);
        let visible = aabb_visible(&planes, wmin.into(), wmax.into());
        reference.push((entity, slot, visible));
    }
    let slots: Vec<u32> = reference.iter().map(|(_, slot, _)| *slot).collect();
    let snap = read_cull_and_occlusion_marks(world, &slots).map_err(port_err)?;

    let mut mismatches = Vec::new();
    let mut gpu_visible = 0u32;
    let mut cpu_visible = 0u32;
    let mut rows = Vec::with_capacity(reference.len());
    for ((entity, slot, cpu), gpu) in reference.into_iter().zip(snap.gpu_visible_per_slot) {
        gpu_visible += u32::from(gpu);
        cpu_visible += u32::from(cpu);
        let row = json!({
            "entity": format!("{entity:?}"),
            "slot": slot,
            "gpu": gpu,
            "cpu": cpu,
        });
        if gpu != cpu {
            mismatches.push(row.clone());
        }
        rows.push(row);
    }

    Ok(json!({
        "enabled": snap.enabled,
        "bound": snap.bound,
        "marks_frame": snap.marks_frame,
        "staleness_note": "GPU 标记 = marks_frame 槽两帧前 compute 输出；对照前提 = 相机与变换自标记产生以来未变",
        "gpu_visible": gpu_visible,
        "cpu_visible": cpu_visible,
        "occlusion": {
            "settings_enabled": snap.occlusion_settings_enabled,
            "dispatched": snap.occlusion_dispatched,
            "fallback": snap.occlusion_fallback,
            "occlusion_visible": snap.occlusion_visible,
            "marks_frame": snap.occ_marks_frame,
        },
        "rows_compared": rows.len(),
        "mismatches": mismatches,
        "rows": rows,
    }))
}

/// `ash_renderer/cull_set_enabled`：写剔除开关（true = compute dispatch，
/// false = host 全可见填充）。返回写入后的状态。
#[system]
pub(crate) fn cull_set_enabled(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let enabled = parse_enabled(params)?;
    res_mut::<CullSettings>(world)?.enabled = enabled;
    Ok(json!({ "enabled": enabled }))
}

/// `ash_renderer/occlusion_set_enabled`：写遮挡开关（true = 金字塔就绪且相机
/// 稳定时 dispatch 遮挡测试，false = host 把遮挡标记填成全可见）。返回写入后的状态。
#[system]
pub(crate) fn occlusion_set_enabled(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let enabled = parse_enabled(params)?;
    res_mut::<OcclusionSettings>(world)?.enabled = enabled;
    Ok(json!({ "enabled": enabled }))
}

/// `ash_renderer/hiz_census` 参数：slot/level 可选（缺省 = 帧槽 0 / 全级）。
#[derive(serde::Deserialize)]
struct HizCensusParams {
    #[serde(default)]
    slot: Option<usize>,
    #[serde(default)]
    level: Option<u32>,
}

/// `ash_renderer/hiz_census`：Hi-Z 金字塔逐级读回统计 min/max/mean 与背景（0）占比。
#[system]
pub(crate) fn hiz_census(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: HizCensusParams = parse_params(params, "params 缺失：需要对象（slot/level 可选）")?;
    let slot = p.slot.unwrap_or(0);
    let levels = read_hiz_census(world, slot, p.level).map_err(port_err)?;
    let rows: Vec<Value> = levels
        .into_iter()
        .map(|c| {
            json!({
                "level": c.level,
                "size": [c.width, c.height],
                "min": c.min,
                "max": c.max,
                "mean": c.mean,
                "zero_ratio": c.zero_ratio,
            })
        })
        .collect();
    Ok(json!({ "slot": slot, "levels": rows }))
}

/// `ash_renderer/occlusion_probe` 参数：entity 可选（缺省 = 全部可绘行），slot
/// 可选（金字塔帧槽，缺省 0）。
#[derive(serde::Deserialize)]
struct OcclusionProbeParams {
    #[serde(default)]
    entity: Option<Entity>,
    #[serde(default)]
    slot: Option<u32>,
}

/// `ash_renderer/occlusion_probe`：遮挡判定 CPU 参照。
#[system]
pub(crate) fn occlusion_probe(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: OcclusionProbeParams =
        parse_params(params, "params 缺失：需要对象（entity/slot 可选）")?;
    let view_proj = brp_view_proj(world, "投屏参照无法计算")?;
    let slot = p.slot.unwrap_or(0) as usize;

    let pool = res::<MeshPool>(world)?;
    let mut meta: Vec<(Entity, u32)> = Vec::new();
    let mut inputs: Vec<OcclusionProbeInput> = Vec::new();
    for (entity, row) in res::<InstanceLedger>(world)?.rows() {
        if p.entity.is_some_and(|want| entity != want) {
            continue;
        }
        let Some(instance_slot) = row.instance_slot else {
            continue;
        };
        let Some(mesh_slot) = pool.resident(row.mesh.id()) else {
            continue;
        };
        meta.push((entity, instance_slot));
        inputs.push(OcclusionProbeInput {
            model: row.model,
            local_aabb: mesh_slot.local_aabb,
        });
    }

    let probed = probe_occlusion_entries(world, &view_proj, slot, &inputs).map_err(port_err)?;
    let rows: Vec<Value> = meta
        .into_iter()
        .zip(probed)
        .map(|((entity, instance_slot), result)| match result {
            OcclusionProbeOutput::BehindCamera => json!({
                "entity": format!("{entity:?}"),
                "slot": instance_slot,
                "verdict": "visible",
                "reason": "角点投影 w≤0（透视无意义，与 shader 一致提前退出）",
            }),
            OcclusionProbeOutput::Probed {
                px_rect,
                level,
                level_size,
                taps,
                occluder,
                obj_depth_max,
                occluded,
            } => json!({
                "entity": format!("{entity:?}"),
                "slot": instance_slot,
                "px_rect": px_rect,
                "level": level,
                "level_size": level_size,
                "taps": taps,
                "occluder": occluder,
                "obj_depth_max": obj_depth_max,
                "occluded": occluded,
            }),
        })
        .collect();
    Ok(json!({ "slot": slot, "rows": rows }))
}
