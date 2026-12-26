//! 环与常驻表内容对账协议薄壳：`ring_census`——收集账本期望行后委托
//! [`ash_render_core::ring_census_port::read_ring_census`] 执行 GPU 读回与类型化解码，
//! 本模块零 GPU 句柄依赖、零裸字节偏移。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use crate::common::params::{parse_params_or_default, port_err, res};
use ash_render_core::ring_census_port::{read_ring_census, RingCensusInputRow};
use ash_scene::InstanceLedger;

/// `ash_renderer/ring_census`：对象记录 + 双帧槽各环逐槽对账（只读）。
#[system]
pub(crate) fn ring_census(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    #[derive(serde::Deserialize, Default)]
    struct P {
        #[serde(default)]
        slot: Option<u32>,
    }
    let p: P = parse_params_or_default(params)?;

    let mut input_rows = Vec::new();
    let mut rows_without_slot = 0usize;
    for (entity, row) in res::<InstanceLedger>(world)?.rows() {
        let Some(slot) = row.instance_slot else {
            rows_without_slot += 1;
            continue;
        };
        if p.slot.is_some_and(|s| s != slot) {
            continue;
        }
        // 开启保底锚时 GPU 对象表绑定的是锚档（row.bound 首元素），对账须按同一锚档网格身份比对。
        let mesh_id = row
            .bound
            .map_or_else(|| row.mesh.id(), |(bound_id, _, _)| bound_id);
        input_rows.push(RingCensusInputRow {
            entity,
            slot,
            mesh_id,
            material_id: row.material.id(),
            model: row.model,
        });
    }

    let report = read_ring_census(world, &input_rows, rows_without_slot).map_err(port_err)?;
    let rows_out: Vec<Value> = report
        .rows
        .iter()
        .map(|row| {
            let obj = row.object_record_actual;
            let mat = row.material_ring_actual;
            json!({
                "entity": format!("{:?}", row.entity),
                "slot": row.slot,
                "material_slot": row.material_slot,
                "object_record_match": row.object_record_match,
                "object_record_actual": {
                    "first_index": obj.first_index,
                    "index_count": obj.index_count,
                    "vertex_base": obj.vertex_base,
                    "material_index": obj.material_index,
                    "aabb_min": obj.aabb_min,
                    "aabb_max": obj.aabb_max,
                },
                "model_ring_match": row.model_ring_match,
                "material_ring_match": row.material_ring_match,
                "material_ring_actual": {
                    "albedo": mat.base_color,
                    "metallic": mat.metallic,
                    "roughness": mat.perceptual_roughness,
                    "reflectance": mat.reflectance,
                    "tex_emissive": mat.tex_emissive,
                    "tex": mat.tex_slots,
                    "sampler": mat.sampler_index,
                    "alpha_mode": mat.alpha.mode,
                    "alpha_cutoff": mat.alpha.cutoff,
                    "emissive": [mat.emissive[0], mat.emissive[1], mat.emissive[2]],
                },
                "mark_combined": row.mark_combined,
                "occ_mark": row.occ_mark,
                "indirect_cmd_match": row.indirect_cmd_match,
                "indirect_cmd_actual": row.indirect_cmd_actual.iter().map(|c| json!({
                    "index_count": c.index_count,
                    "instance_count": c.instance_count,
                    "first_index": c.first_index,
                    "vertex_offset": c.vertex_offset.cast_unsigned(),
                    "first_instance": c.first_instance,
                })).collect::<Vec<_>>(),
                "in_presence": row.in_presence,
            })
        })
        .collect();

    Ok(json!({
        "rows": rows_out,
        "object_record_all_match": report.object_record_mismatch_rows == 0,
        "model_all_match": report.model_mismatch_rows == 0,
        "material_all_match": report.material_mismatch_rows == 0,
        "indirect_cmd_all_match": report.indirect_cmd_mismatch_rows == 0,
        "object_record_mismatch_rows": report.object_record_mismatch_rows,
        "model_mismatch_rows": report.model_mismatch_rows,
        "material_mismatch_rows": report.material_mismatch_rows,
        "indirect_cmd_mismatch_rows": report.indirect_cmd_mismatch_rows,
        "rows_without_slot": report.rows_without_slot,
        "rows_mesh_not_resident": report.rows_mesh_not_resident,
        "materials_missing": report.materials_missing,
        "note": "读数 = 帧槽直址快照；判读以两帧槽一致地错为准",
    }))
}
