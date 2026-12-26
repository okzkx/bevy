//! 环与常驻表内容对账强类型控制面（零 `serde_json`）：
//! 统一封装对象表、模型环、材质环、在场环、标记环与 indirect 命令环的 GPU 读回及
//! `instance_records::decode_*` 解码，彻底消除上层对底层 GPU 缓冲与私有字节偏移的穿透。

use bevy::asset::AssetId;
use bevy::math::Mat4;
use bevy::mesh::Mesh;
use bevy::prelude::{Entity, World};

use ash_common::material::AshMaterial;

use crate::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use crate::core::device::one_shot_readback::readback_buffer;
use crate::core::device::transfer::Uploader;
use crate::core::port_error::{
    port_internal, port_read_buffer, port_res, port_res_mut, port_words, PortError,
};
use crate::resident::assets::image_cache::ImageCache;
use crate::resident::assets::mesh_pool::MeshPool;

use super::instance_records::{
    decode_indirect_command, decode_lod_entry, decode_material_record, decode_object_record,
    encode_ash_material, material_is_transparent, pack_model, pack_object_record,
    IndirectCommandData, LodEntryData, MaterialRecordData, ObjectRecordData,
    INDIRECT_COMMAND_SIZE, LOD_ENTRY_SIZE, LOD_TABLE_STRIDE, MATERIAL_RECORD_SIZE, MAX_LOD_LEVELS,
    MODEL_STRIDE, OBJECT_RECORD_SIZE,
};
use super::instance_table::InstanceTable;

/// 单行宿主侧期望输入（由调用方从 `InstanceLedger` 过滤提取）。
/// `mesh_id` 须传对象表实际绑定的锚档网格身份（如 `row.bound` 首元素，未绑定时回退 `row.mesh.id()`）。
#[derive(Clone, Debug)]
pub struct RingCensusInputRow {
    pub entity: Entity,
    pub slot: u32,
    pub mesh_id: AssetId<Mesh>,
    pub material_id: AssetId<AshMaterial>,
    pub model: Mat4,
}

/// 单行对账结果（全部已类型化解码，无裸字节偏移）。
#[derive(Clone, Debug)]
pub struct RingCensusRowReport {
    pub entity: Entity,
    pub slot: u32,
    pub material_slot: u32,
    pub object_record_match: bool,
    pub object_record_actual: ObjectRecordData,
    pub model_ring_match: [bool; MAX_FRAMES_IN_FLIGHT],
    pub material_ring_match: [bool; MAX_FRAMES_IN_FLIGHT],
    pub material_ring_actual: MaterialRecordData,
    pub mark_combined: [u32; MAX_FRAMES_IN_FLIGHT],
    pub occ_mark: [u32; MAX_FRAMES_IN_FLIGHT],
    pub indirect_cmd_match: [bool; MAX_FRAMES_IN_FLIGHT],
    pub indirect_cmd_actual: [IndirectCommandData; MAX_FRAMES_IN_FLIGHT],
    pub in_presence: [bool; MAX_FRAMES_IN_FLIGHT],
}

/// `ring_census` 全量对账强类型报告。
#[derive(Clone, Debug)]
pub struct RingCensusReport {
    pub rows: Vec<RingCensusRowReport>,
    pub object_record_mismatch_rows: usize,
    pub model_mismatch_rows: usize,
    pub material_mismatch_rows: usize,
    pub indirect_cmd_mismatch_rows: usize,
    pub rows_without_slot: usize,
    pub rows_mesh_not_resident: usize,
    pub materials_missing: usize,
}

struct PreparedExpect {
    entity: Entity,
    slot: u32,
    mat_slot: u32,
    is_transparent: bool,
    model_bytes: [u8; MODEL_STRIDE as usize],
    material_bytes: [u8; MATERIAL_RECORD_SIZE as usize],
    expected_object: Option<([u8; OBJECT_RECORD_SIZE as usize], ObjectRecordData)>,
}

/// 复刻 `common/core/lod_pick.wgsl::pick_lod_entry` 的选档回退规则（从 `level` 向 0 找首个非空条目，否则回退 `rec`）。
fn resolve_expected_lod_pins(
    rec: &ObjectRecordData,
    lod_entries: &[LodEntryData; MAX_LOD_LEVELS as usize],
    level: u32,
) -> LodEntryData {
    let mut l = level.min(MAX_LOD_LEVELS - 1) as usize;
    loop {
        let e = lod_entries[l];
        if e.index_count != 0 {
            return e;
        }
        if l == 0 {
            break;
        }
        l -= 1;
    }
    LodEntryData {
        first_index: rec.first_index,
        index_count: rec.index_count,
        vertex_base: rec.vertex_base,
    }
}

/// 执行对象表与双帧槽各环 GPU 内容读回并对账。
///
/// # Errors
/// 资源缺席、行材质无 GPU 槽、GPU 读回或字节解码越界。
pub fn read_ring_census(
    world: &mut World,
    input_rows: &[RingCensusInputRow],
    rows_without_slot: usize,
) -> Result<RingCensusReport, PortError> {
    let mut materials_missing = 0usize;
    let (expected, used_slots) = {
        let std_materials = port_res::<bevy::asset::Assets<AshMaterial>>(world)?;
        let image_cache = port_res::<ImageCache>(world)?;
        let tables = port_res::<InstanceTable>(world)?;
        let pool = port_res::<MeshPool>(world)?;

        let mut list = Vec::with_capacity(input_rows.len());
        for row in input_rows {
            let Some(material) = std_materials.get(row.material_id) else {
                materials_missing += 1;
                continue;
            };
            let mat_slot = tables.material_slot(row.material_id).ok_or_else(|| {
                PortError::internal(format!(
                    "行 {:?} 材质 {:?} 无 GPU 槽——实例槽不变式破缺",
                    row.entity, row.material_id
                ))
            })?;
            let expected_object = pool.resident(row.mesh_id).map(|mesh_slot| {
                let (min, max) = mesh_slot.local_aabb;
                let bytes = pack_object_record(
                    mesh_slot.first_index(),
                    mesh_slot.index_count,
                    mesh_slot.vertex_base(),
                    mat_slot,
                    min,
                    max,
                );
                let data = ObjectRecordData {
                    first_index: mesh_slot.first_index(),
                    index_count: mesh_slot.index_count,
                    vertex_base: mesh_slot.vertex_base(),
                    material_index: mat_slot,
                    aabb_min: min,
                    aabb_max: max,
                };
                (bytes, data)
            });
            list.push(PreparedExpect {
                entity: row.entity,
                slot: row.slot,
                mat_slot,
                is_transparent: material_is_transparent(material),
                model_bytes: pack_model(&row.model),
                material_bytes: encode_ash_material(material, image_cache),
                expected_object,
            });
        }
        (list, tables.used_object_slots())
    };

    // object_buffer 由独立 transfer 队列（Uploader）上传：读回在图形队列执行，先等在飞上传落地
    if let Some(uploader) = world.get_resource::<Uploader>() {
        uploader
            .wait_all_uploads()
            .map_err(port_internal("等待对象表在飞上传失败"))?;
    }

    let mut object_bytes = vec![0u8; used_slots as usize * OBJECT_RECORD_SIZE as usize];
    {
        let ctx = port_res::<Context>(world)?;
        let obj_buf = port_res::<InstanceTable>(world)?.object_buffer();
        readback_buffer(ctx, obj_buf, &mut object_bytes)
            .map_err(port_internal("对象表读回失败"))?;
    }

    let mut presence_lists: [Vec<u32>; MAX_FRAMES_IN_FLIGHT] = Default::default();
    {
        let mut tables = port_res_mut::<InstanceTable>(world)?;
        for (frame, list) in presence_lists.iter_mut().enumerate() {
            let len = tables.presence_len(frame).min(used_slots) as usize;
            if len == 0 {
                continue;
            }
            let bytes = port_read_buffer(
                tables.presence_ring(frame),
                len * 4,
                "在场环读失败",
            )?;
            *list = port_words(&bytes)
                .into_iter()
                .filter(|s| u64::from(*s) < u64::from(used_slots))
                .collect();
        }
    }

    let mut combined_marks: [Vec<u32>; MAX_FRAMES_IN_FLIGHT] = Default::default();
    let mut occ_only_marks: [Vec<u32>; MAX_FRAMES_IN_FLIGHT] = Default::default();
    let mut lod_levels: [Vec<u32>; MAX_FRAMES_IN_FLIGHT] = Default::default();
    let mut commands: [Vec<IndirectCommandData>; MAX_FRAMES_IN_FLIGHT] = Default::default();
    let indirect_buffers = {
        let tables = port_res::<InstanceTable>(world)?;
        std::array::from_fn::<_, MAX_FRAMES_IN_FLIGHT, _>(|f| tables.indirect_buffer(f))
    };
    for frame in 0..MAX_FRAMES_IN_FLIGHT {
        {
            let ctx = port_res::<Context>(world)?;
            let tables = port_res::<InstanceTable>(world)?;
            combined_marks[frame] = tables
                .readback_marks(ctx, frame, used_slots as usize)
                .map_err(port_internal("标记环回读失败"))?;
            occ_only_marks[frame] = tables
                .readback_occ_marks(ctx, frame, used_slots as usize)
                .map_err(port_internal("遮挡标记环回读失败"))?;
            lod_levels[frame] = tables
                .readback_lod_levels(ctx, frame, used_slots as usize)
                .map_err(port_internal("LOD 档位环回读失败"))?;
        }
        let count = presence_lists[frame].len();
        let mut bytes = vec![0u8; count * INDIRECT_COMMAND_SIZE as usize];
        readback_buffer(port_res::<Context>(world)?, indirect_buffers[frame], &mut bytes)
            .map_err(port_internal("indirect 命令环读回失败"))?;
        let mut decoded = Vec::with_capacity(count);
        const INDIRECT_CMD_BYTES: usize = INDIRECT_COMMAND_SIZE as usize;
        for chunk in bytes.as_chunks::<INDIRECT_CMD_BYTES>().0 {
            let cmd = decode_indirect_command(chunk)
                .ok_or_else(|| PortError::internal("indirect 命令字节解码失败"))?;
            decoded.push(cmd);
        }
        commands[frame] = decoded;
    }

    let mut rows = Vec::with_capacity(expected.len());
    let mut record_mismatches = 0usize;
    let mut model_mismatches = 0usize;
    let mut material_mismatches = 0usize;
    let mut command_mismatches = 0usize;
    let mut rows_mesh_not_resident = 0usize;

    let mut tables = port_res_mut::<InstanceTable>(world)?;
    for row in &expected {
        let mut model_match = [false; MAX_FRAMES_IN_FLIGHT];
        let mut material_match = [false; MAX_FRAMES_IN_FLIGHT];
        let mut material_actual = [[0u8; MATERIAL_RECORD_SIZE as usize]; MAX_FRAMES_IN_FLIGHT];
        for frame in 0..MAX_FRAMES_IN_FLIGHT {
            let mut model_buf = [0u8; MODEL_STRIDE as usize];
            tables
                .model_ring(frame)
                .read(u64::from(row.slot) * MODEL_STRIDE, &mut model_buf)
                .map_err(port_internal("模型环读失败"))?;
            model_match[frame] = model_buf == row.model_bytes;
            tables
                .material_ring(frame)
                .read(
                    u64::from(row.mat_slot) * MATERIAL_RECORD_SIZE,
                    &mut material_actual[frame],
                )
                .map_err(port_internal("材质环读失败"))?;
            material_match[frame] = material_actual[frame] == row.material_bytes;
        }
        if !model_match.iter().all(|m| *m) {
            model_mismatches += 1;
        }
        if !material_match.iter().all(|m| *m) {
            material_mismatches += 1;
        }

        let rec_off = row.slot as usize * OBJECT_RECORD_SIZE as usize;
        let rec_slice = object_bytes
            .get(rec_off..rec_off + OBJECT_RECORD_SIZE as usize)
            .ok_or_else(|| {
                PortError::internal(format!(
                    "对象表读回越界：槽 {} 超出 {} 字节",
                    row.slot,
                    object_bytes.len()
                ))
            })?;
        let object_record_actual = decode_object_record(rec_slice)
            .ok_or_else(|| PortError::internal("对象记录解码失败"))?;
        let record_match = row
            .expected_object
            .as_ref()
            .is_some_and(|(exp_bytes, _)| exp_bytes.as_slice() == rec_slice);
        if !record_match {
            record_mismatches += 1;
        }
        let exp_obj = row.expected_object.as_ref().map(|(_, data)| data);
        if exp_obj.is_none() {
            rows_mesh_not_resident += 1;
        }

        let mut cmd_match = [false; MAX_FRAMES_IN_FLIGHT];
        let mut cmd_actual = [IndirectCommandData {
            index_count: 0,
            instance_count: 0,
            first_index: 0,
            vertex_offset: 0,
            first_instance: 0,
        }; MAX_FRAMES_IN_FLIGHT];
        for frame in 0..MAX_FRAMES_IN_FLIGHT {
            let mark = combined_marks[frame]
                .get(row.slot as usize)
                .copied()
                .unwrap_or(0);
            let selected_lod = lod_levels[frame]
                .get(row.slot as usize)
                .copied()
                .unwrap_or(0);
            let mut lod_raw = [0u8; LOD_TABLE_STRIDE as usize];
            tables
                .lod_table_ring(frame)
                .read(u64::from(row.slot) * LOD_TABLE_STRIDE, &mut lod_raw)
                .map_err(port_internal("LOD 变体表环读失败"))?;
            let mut lod_entries = [LodEntryData {
                first_index: 0,
                index_count: 0,
                vertex_base: 0,
            }; MAX_LOD_LEVELS as usize];
            for (lv, dst) in lod_entries.iter_mut().enumerate() {
                let off = lv * LOD_ENTRY_SIZE as usize;
                *dst = decode_lod_entry(&lod_raw[off..off + LOD_ENTRY_SIZE as usize])
                    .ok_or_else(|| PortError::internal("LOD 变体条目解码失败"))?;
            }
            let found = commands[frame]
                .iter()
                .find(|c| c.first_instance == row.slot)
                .copied()
                .unwrap_or(cmd_actual[frame]);
            cmd_match[frame] = exp_obj.is_some_and(|exp| {
                let pins = resolve_expected_lod_pins(exp, &lod_entries, selected_lod);
                let expected_instances = if row.is_transparent || pins.index_count == 0 {
                    0
                } else {
                    mark
                };
                found.index_count == pins.index_count
                    && found.instance_count == expected_instances
                    && found.first_index == pins.first_index
                    && found.vertex_offset.cast_unsigned() == pins.vertex_base
                    && found.first_instance == row.slot
            });
            cmd_actual[frame] = found;
        }
        if !cmd_match.iter().all(|m| *m) {
            command_mismatches += 1;
        }

        let material_ring_actual = decode_material_record(&material_actual[0])
            .ok_or_else(|| PortError::internal("材质记录解码失败"))?;
        let mark_combined = std::array::from_fn(|f| {
            combined_marks[f].get(row.slot as usize).copied().unwrap_or(0)
        });
        let occ_mark = std::array::from_fn(|f| {
            occ_only_marks[f].get(row.slot as usize).copied().unwrap_or(0)
        });
        let in_presence = std::array::from_fn(|f| presence_lists[f].contains(&row.slot));

        rows.push(RingCensusRowReport {
            entity: row.entity,
            slot: row.slot,
            material_slot: row.mat_slot,
            object_record_match: record_match,
            object_record_actual,
            model_ring_match: model_match,
            material_ring_match: material_match,
            material_ring_actual,
            mark_combined,
            occ_mark,
            indirect_cmd_match: cmd_match,
            indirect_cmd_actual: cmd_actual,
            in_presence,
        });
    }

    Ok(RingCensusReport {
        rows,
        object_record_mismatch_rows: record_mismatches,
        model_mismatch_rows: model_mismatches,
        material_mismatch_rows: material_mismatches,
        indirect_cmd_mismatch_rows: command_mismatches,
        rows_without_slot,
        rows_mesh_not_resident,
        materials_missing,
    })
}
