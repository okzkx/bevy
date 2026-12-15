//! 实例环写入：模型环 / 材质环 / 在场环 / LOD 变体表环。
//!
//! `draw_frame` 在 `wait_for_slot` 之后调用（fence 证据同本帧 UBO），都写本帧槽的环：
//! 模型增量 + 材质全量 + 在场全量 + LOD 表增量。任一环失败 = 渲染链无法继续，方法内部
//! 按致命冒泡。
//!
//! 这是 driver 层的写入用例：输入是 scene 层账本、Bevy 资产容器与驻留池，
//! [`InstanceTable`] 只作为落点。所以写成自由函数而非 `InstanceTable` 的固有方法——
//! 类型与其方法表留在 `render::resident::tables::instance_table`，依赖方向保持
//! `driver → render`，不反向。

use bevy::asset::AssetId;
use bevy::pbr::StandardMaterial;
use bevy::prelude::*;

use crate::common::bytes::put_u32s;
use crate::common::error_syntax::ResultTierExt;
use crate::render::{
    instance_abi::{
        material_alpha_fields, material_is_transparent, pack_lod_entry, pack_material_record,
        pack_model, LOD_ENTRY_SIZE, LOD_TABLE_STRIDE, MATERIAL_RECORD_SIZE, MODEL_STRIDE,
        NO_TEXTURE_INDEX,
    },
    BindlessTextureTable, ImageCache, InstanceTable, MeshPool,
};
use crate::scene::{InstanceLedger, InstanceRow, LodGroups};

/// 账本行及其实例槽。行已清/槽未落 = None：槽位在回收途中或从未分配，环内容无人
/// 读，调用方跳过。
fn row_with_slot(ledger: &InstanceLedger, entity: Entity) -> Option<(&InstanceRow, u32)> {
    let row = ledger.row(entity)?;
    Some((row, row.instance_slot?))
}

/// 写模型环（增量）：改动行跨两个帧槽各写一次（两帧后两个环都新鲜），静态场景零写入。
pub(crate) fn write_model_ring(
    table: &mut InstanceTable,
    ledger: &InstanceLedger,
    model_dirty: &[Entity],
    frame: usize,
) -> Result<(), BevyError> {
    for entity in model_dirty {
        let Some((row, slot)) = row_with_slot(ledger, *entity) else {
            continue;
        };
        let bytes = pack_model(&row.model);
        table
            .model_ring(frame)
            .write(u64::from(slot) * MODEL_STRIDE, &bytes)
            .or_fatal("模型环写失败，渲染链无法继续")?;
    }
    Ok(())
}

/// 写材质环（全量）：可绘行的去重材质 → 本帧槽的环。内容每帧从资产容器/驻留缓存
/// 现读，材质参数变化与贴图换槽自动次帧生效；同时返回本帧在场活跃材质中是否存在透明材质，
/// 供透明前向链在 0 透明帧真正跳过 105 趟 bitonic sort 与空前向 pass。
///
/// 不做增量：全量重写本身就是材质内容的变更通道，增量写会把参数变化冻结在旧记录
/// 里，还得另开通道补齐。
pub(crate) fn write_material_ring(
    table: &mut InstanceTable,
    std_materials: &Assets<StandardMaterial>,
    image_cache: &ImageCache,
    materials: &[AssetId<StandardMaterial>],
    frame: usize,
) -> Result<bool, BevyError> {
    let mut has_transparent = false;
    for id in materials {
        let Some(material) = std_materials.get(*id) else {
            continue; // 行级判定已暂缓缺材质的行，环侧不补写
        };
        let Some(slot) = table.material_slot(*id) else {
            continue; // 可绘行的材质槽必在；防御性跳过
        };
        has_transparent |= material_is_transparent(material);
        let color = material.base_color.to_linear();
        let resident = |texture: Option<&Handle<Image>>| {
            texture.and_then(|handle| image_cache.slots(handle.id()))
        };
        let slots = resident(material.base_color_texture.as_ref())
            .unwrap_or_else(BindlessTextureTable::fallback_slots);
        // 其余四贴图缺席写 NO_TEXTURE_INDEX（shader 跳过采样）。roughness 记 perceptual
        // 域、reflectance 记原值，clamp 与换算在 shader 端
        let optional_slot = |texture: Option<&Handle<Image>>| {
            resident(texture).map_or(NO_TEXTURE_INDEX, |slots| slots.texture)
        };
        let alpha = material_alpha_fields(material);
        let emissive = material.emissive;
        let bytes = pack_material_record(
            [color.red, color.green, color.blue, color.alpha],
            material.metallic,
            material.perceptual_roughness,
            material.reflectance,
            [
                slots.texture,
                optional_slot(material.normal_map_texture.as_ref()),
                optional_slot(material.metallic_roughness_texture.as_ref()),
                optional_slot(material.occlusion_texture.as_ref()),
            ],
            optional_slot(material.emissive_texture.as_ref()),
            slots.sampler,
            alpha,
            [emissive.red, emissive.green, emissive.blue, 0.0],
        );
        table
            .material_ring(frame)
            .write(u64::from(slot) * MATERIAL_RECORD_SIZE, &bytes)
            .or_fatal("材质环写失败，渲染链无法继续")?;
    }
    Ok(has_transparent)
}

/// 写在场环（全量）：可绘行槽号列表 → 本帧槽的环。复用调用方 `scratch` 字节缓冲，
/// 首帧扩容后热路径零堆分配。
pub(crate) fn write_presence_ring(
    table: &mut InstanceTable,
    slots: &[u32],
    frame: usize,
    scratch: &mut Vec<u8>,
) -> Result<(), BevyError> {
    if slots.is_empty() {
        return Ok(()); // 空场：环内容无人读（dispatch 上界 = count = 0）
    }
    let byte_len = slots.len() * 4;
    scratch.resize(byte_len, 0);
    put_u32s(scratch, 0, slots);
    table
        .presence_ring(frame)
        .write(0, &scratch[..byte_len])
        .or_fatal("在场环写失败，渲染链无法继续")
}

/// 写 LOD 变体表环（增量）：换槽或档位资产到货的行 → 本帧槽的表环写该槽各档绘制
/// 参数，未驻留的档保持 0（消费端回退）。level 0 = 本行基准 mesh；保底锚开启时
/// 基准可能未驻留，此时回退对象记录的参数，即保底档。同槽的档位环一并清 0：换槽 =
/// 新对象，从最细档重新收敛（另一帧槽的环随奇偶脏集下帧补写）。
pub(crate) fn write_lod_table_ring(
    table: &mut InstanceTable,
    ledger: &InstanceLedger,
    pool: &MeshPool,
    lod_groups: &LodGroups,
    lod_dirty: &[Entity],
    frame: usize,
) -> Result<Vec<u32>, BevyError> {
    let mut clear_lod_slots = Vec::with_capacity(lod_dirty.len());
    for entity in lod_dirty {
        let Some((row, slot)) = row_with_slot(ledger, *entity) else {
            continue;
        };
        let mut bytes = [0u8; LOD_TABLE_STRIDE as usize];
        let mut put_entry = |level: usize, id| {
            if let Some(mesh_slot) = pool.resident(id) {
                let o = level * LOD_ENTRY_SIZE as usize;
                let entry = pack_lod_entry(
                    mesh_slot.first_index(),
                    mesh_slot.index_count,
                    mesh_slot.vertex_base(),
                );
                bytes[o..o + LOD_ENTRY_SIZE as usize].copy_from_slice(&entry);
            }
        };
        put_entry(0, row.mesh.id());
        if let Some(levels) = lod_groups.levels_of(row.mesh.id()) {
            for (level, handle) in levels.iter().enumerate().skip(1) {
                if let Some(handle) = handle {
                    put_entry(level, handle.id());
                }
            }
        }
        table
            .lod_table_ring(frame)
            .write(u64::from(slot) * LOD_TABLE_STRIDE, &bytes)
            .or_fatal("LOD 表环写失败，渲染链无法继续")?;
        clear_lod_slots.push(slot);
    }
    Ok(clear_lod_slots)
}

#[cfg(test)]
mod tests {
    use crate::render::instance_abi::material_is_transparent;
    use bevy::pbr::StandardMaterial;
    use bevy::prelude::AlphaMode;

    fn any_transparent<'a>(materials: impl IntoIterator<Item = &'a StandardMaterial>) -> bool {
        materials.into_iter().any(material_is_transparent)
    }

    /// 0 → 1 → 0 动态切换材质 alpha_mode（不透明 ↔ 半透明）必须实时翻转判定，不滞后。
    #[test]
    fn transparent_material_detection_tracks_dynamic_toggles() {
        let opaque = StandardMaterial {
            alpha_mode: AlphaMode::Opaque,
            ..Default::default()
        };
        let mask = StandardMaterial {
            alpha_mode: AlphaMode::Mask(0.5),
            ..Default::default()
        };
        let mut dynamic = StandardMaterial {
            alpha_mode: AlphaMode::Opaque,
            ..Default::default()
        };
        assert!(!any_transparent([&opaque, &mask, &dynamic]));
        dynamic.alpha_mode = AlphaMode::Blend;
        assert!(any_transparent([&opaque, &mask, &dynamic]));
        dynamic.alpha_mode = AlphaMode::Add;
        assert!(any_transparent([&opaque, &mask, &dynamic]));
        dynamic.alpha_mode = AlphaMode::Opaque;
        assert!(!any_transparent([&opaque, &mask, &dynamic]));
    }
}
