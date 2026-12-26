//! 局部光源控制面：`light_spawn` / `light_update` / `light_remove` / `light_stats`。
//! 返回纯强类型 Rust 结构与 [`PortError`]，不包含任何 `serde_json` 序列化耦合。

use bevy::log::debug;
use bevy::math::Vec3;
use bevy::prelude::World;

use ash_render_core::core::port_error::{
    port_internal as internal_err, port_res as res, port_res_mut as res_mut, PortError,
};
use ash_render_core::resident::tables::light_record::{
    LightRecord, SpotLightDesc, LIGHT_FLAG_SHADOW, LIGHT_STORE_CAPACITY, LIGHT_TYPE_POINT,
    LIGHT_TYPE_SHIFT, LIGHT_TYPE_SPOT,
};

use super::super::lighting_gpu::LightingGpu;

/// 光源注入公共参数（spawn 必填 pos/color；update 逐项可选合并；支持点光/聚光）。
#[derive(serde::Deserialize)]
pub struct LightParams {
    pos: Option<[f32; 3]>,
    radius: Option<f32>,
    color: Option<[f32; 3]>,
    intensity: Option<f32>,
    /// shadow 标志位（写入灯表 flags）。
    shadow: Option<bool>,
    /// 光源类型："point"（默认）或 "spot"。
    #[serde(rename = "type")]
    kind: Option<String>,
    /// 聚光照射方向（世界向量，自动归一化）。
    dir: Option<[f32; 3]>,
    /// 聚光内锥角（度）。
    inner_angle_deg: Option<f32>,
    /// 聚光外锥角（度）。
    outer_angle_deg: Option<f32>,
}

impl LightParams {
    /// 校验全部给定字段为有限值且落在物理/枚举合法区间。
    fn validate(&self) -> Result<(), PortError> {
        if let Some(pos) = self.pos
            && !pos.iter().all(|v| v.is_finite())
        {
            return Err(PortError::invalid_params("pos 必须全为有限浮点数"));
        }
        if let Some(radius) = self.radius
            && (!radius.is_finite() || radius <= 0.0)
        {
            return Err(PortError::invalid_params(format!(
                "radius {radius} 非法——作用半径必须为有限正数"
            )));
        }
        if let Some(color) = self.color
            && !color.iter().all(|v| v.is_finite() && *v >= 0.0)
        {
            return Err(PortError::invalid_params("color 必须为非负有限 RGB"));
        }
        if let Some(intensity) = self.intensity
            && (!intensity.is_finite() || intensity < 0.0)
        {
            return Err(PortError::invalid_params(format!(
                "intensity {intensity} 非法——光照强度必须为非负有限数"
            )));
        }
        if let Some(kind) = self.kind.as_deref()
            && !kind.eq_ignore_ascii_case("point")
            && !kind.eq_ignore_ascii_case("spot")
        {
            return Err(PortError::invalid_params(format!(
                "type `{kind}` 非法（仅支持 \"point\" 或 \"spot\"）"
            )));
        }
        if let Some(dir) = self.dir
            && !dir.iter().all(|v| v.is_finite())
        {
            return Err(PortError::invalid_params("dir 必须全为有限浮点数"));
        }
        if let Some(inner) = self.inner_angle_deg
            && (!inner.is_finite() || !(0.0..90.0).contains(&inner))
        {
            return Err(PortError::invalid_params(format!(
                "inner_angle_deg {inner} 非法（须在 [0, 90) 度内）"
            )));
        }
        if let Some(outer) = self.outer_angle_deg
            && (!outer.is_finite() || !(0.0..90.0).contains(&outer))
        {
            return Err(PortError::invalid_params(format!(
                "outer_angle_deg {outer} 非法（须在 [0, 90) 度内）"
            )));
        }
        Ok(())
    }

/// 聚光灯默认内/外半角（度），新建与点光切聚光共用同一基准。
const DEFAULT_SPOT_INNER_DEG: f32 = 20.0;
const DEFAULT_SPOT_OUTER_DEG: f32 = 35.0;

    fn merge_onto(self, record: &mut LightRecord) {
        if let Some(pos) = self.pos {
            record.pos_radius[..3].copy_from_slice(&pos);
        }
        if let Some(radius) = self.radius {
            record.pos_radius[3] = radius;
        }
        if let Some(color) = self.color {
            record.color_intensity[..3].copy_from_slice(&color);
        }
        if let Some(intensity) = self.intensity {
            record.color_intensity[3] = intensity;
        }
        match self.shadow {
            Some(true) => record.flags |= LIGHT_FLAG_SHADOW,
            Some(false) => record.flags &= !LIGHT_FLAG_SHADOW,
            None => {}
        }
        if let Some(kind) = self.kind.as_deref() {
            let code = if kind.eq_ignore_ascii_case("spot") {
                LIGHT_TYPE_SPOT
            } else {
                LIGHT_TYPE_POINT
            };
            // 点光首次切为聚光时补齐默认朝向与内外锥角，避免遗留零向量导致聚光熄灭。
            if code == LIGHT_TYPE_SPOT && record.light_type() != LIGHT_TYPE_SPOT {
                record.dir = [0.0, -1.0, 0.0, 0.0];
                record.cos_inner = bevy::math::ops::cos(Self::DEFAULT_SPOT_INNER_DEG.to_radians());
                record.cos_outer = bevy::math::ops::cos(Self::DEFAULT_SPOT_OUTER_DEG.to_radians());
            }
            record.flags = (record.flags & !(0xFF << LIGHT_TYPE_SHIFT)) | (code << LIGHT_TYPE_SHIFT);
        }
        if let Some(d) = self.dir {
            let v = Vec3::from_array(d).normalize_or(Vec3::NEG_Y);
            record.dir = [v.x, v.y, v.z, 0.0];
        }
        if let Some(outer_deg) = self.outer_angle_deg {
            let outer = outer_deg
                .to_radians()
                .clamp(0.01, std::f32::consts::FRAC_PI_2 - 0.01);
            record.cos_outer = bevy::math::ops::cos(outer);
            if record.cos_inner < record.cos_outer {
                record.cos_inner = record.cos_outer;
            }
        }
        if let Some(inner_deg) = self.inner_angle_deg {
            let inner = inner_deg
                .to_radians()
                .clamp(0.0, std::f32::consts::FRAC_PI_2 - 0.01);
            record.cos_inner = bevy::math::ops::cos(inner).max(record.cos_outer);
        }
    }
}

/// `light_update` 入参：槽号 + 逐项可选合并字段。
#[derive(serde::Deserialize)]
pub struct LightUpdateParams {
    slot: u32,
    #[serde(flatten)]
    changes: LightParams,
}

/// `light_spawn` 强类型返回。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightSpawnResult {
    pub slot: u32,
    pub count: u32,
}

/// `light_update` 强类型返回。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightUpdateResult {
    pub slot: u32,
}

/// `light_remove` 强类型返回。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightRemoveResult {
    pub slot: u32,
    pub count: u32,
}

/// 单盏活跃局部光源的强类型镜像。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightEntrySnapshot {
    pub slot: u32,
    pub pos: [f32; 3],
    pub radius: f32,
    pub color: [f32; 3],
    pub intensity: f32,
    pub shadow: bool,
    pub light_type: u32,
}

/// `light_stats` 强类型快照。
#[derive(Debug, Clone, PartialEq)]
pub struct LightStatsSnapshot {
    pub count: u32,
    pub active: usize,
    pub capacity: u32,
    pub dirty: usize,
    pub dirty_writes_total: u64,
    pub lights: Vec<LightEntrySnapshot>,
}

/// 注入一盏局部光源进常驻表，返回稳定槽号与当前高水位。
///
/// # Errors
/// 参数缺失 / 半径非正 / 容量耗尽。
pub fn spawn_light_port(p: LightParams, world: &mut World) -> Result<LightSpawnResult, PortError> {
    p.validate()?;
    let pos = p
        .pos
        .ok_or_else(|| PortError::invalid_params("params 缺失：需要 pos（光源世界位置）"))?;
    let color = p
        .color
        .ok_or_else(|| PortError::invalid_params("params 缺失：需要 color（线性 RGB）"))?;
    let radius = p.radius.unwrap_or(10.0);
    let intensity = p.intensity.unwrap_or(10.0);
    let mut record = if p
        .kind
        .as_deref()
        .is_some_and(|k| k.eq_ignore_ascii_case("spot"))
    {
        LightRecord::spot(SpotLightDesc {
            pos,
            radius,
            color,
            intensity,
            dir: Vec3::NEG_Y.to_array(),
            inner_angle: LightParams::DEFAULT_SPOT_INNER_DEG.to_radians(),
            outer_angle: LightParams::DEFAULT_SPOT_OUTER_DEG.to_radians(),
            shadow: false,
        })
    } else {
        LightRecord::point(pos, radius, color, intensity, false)
    };
    p.merge_onto(&mut record);
    let mut lighting = res_mut::<LightingGpu>(world)?;
    let table = lighting.clusters_mut();
    let slot = table
        .spawn_light(record)
        .map_err(internal_err("光源 spawn 失败"))?;
    debug!("BRP spawn 局部光源 → 常驻表槽 {slot}（radius {radius}）");
    Ok(LightSpawnResult {
        slot,
        count: table.light_count(),
    })
}

/// 原位更新已注入光源的参数（槽号不变，下帧脏行生效）。
///
/// # Errors
/// 槽号不在场 / 参数非法 / 更新失败。
pub fn update_light_port(
    p: LightUpdateParams,
    world: &mut World,
) -> Result<LightUpdateResult, PortError> {
    p.changes.validate()?;
    let mut lighting = res_mut::<LightingGpu>(world)?;
    let table = lighting.clusters_mut();
    let mut record = table
        .light_record(p.slot)
        .ok_or_else(|| PortError::invalid_params(format!("光源槽 {} 不在场", p.slot)))?;
    p.changes.merge_onto(&mut record);
    table
        .update_light(p.slot, record)
        .map_err(internal_err("光源 update 失败"))?;
    Ok(LightUpdateResult { slot: p.slot })
}

/// 回收一盏已注入光源（槽归还 free list，下帧两帧槽改写为死灯）。
///
/// # Errors
/// 槽号不在场。
pub fn remove_light_port(slot: u32, world: &mut World) -> Result<LightRemoveResult, PortError> {
    let mut lighting = res_mut::<LightingGpu>(world)?;
    let table = lighting.clusters_mut();
    table
        .remove_light(slot)
        .map_err(internal_err("光源 remove 失败"))?;
    Ok(LightRemoveResult {
        slot,
        count: table.light_count(),
    })
}

/// 读取常驻局部光源表的强类型账面快照。
///
/// # Errors
/// `LightingGpu` 资源缺席。
pub fn read_light_stats(world: &World) -> Result<LightStatsSnapshot, PortError> {
    let lighting = res::<LightingGpu>(world)?;
    let table = lighting.clusters();
    let lights: Vec<LightEntrySnapshot> = table
        .active_light_slots()
        .into_iter()
        .filter_map(|slot| {
            table.light_record(slot).map(|r| LightEntrySnapshot {
                slot,
                pos: [r.pos_radius[0], r.pos_radius[1], r.pos_radius[2]],
                radius: r.pos_radius[3],
                color: [
                    r.color_intensity[0],
                    r.color_intensity[1],
                    r.color_intensity[2],
                ],
                intensity: r.color_intensity[3],
                shadow: r.flags & LIGHT_FLAG_SHADOW != 0,
                light_type: r.light_type(),
            })
        })
        .collect();
    Ok(LightStatsSnapshot {
        count: table.light_count(),
        active: lights.len(),
        capacity: LIGHT_STORE_CAPACITY,
        dirty: table.light_dirty_count(),
        dirty_writes_total: table.light_dirty_writes_total(),
        lights,
    })
}

/// 查询指定槽位活跃局部光源的世界坐标与作用半径（供宿主视角聚焦回调使用）。
#[must_use]
pub fn local_light_sphere(world: &World, slot: u32) -> Option<(Vec3, f32)> {
    let record = world
        .get_resource::<LightingGpu>()?
        .clusters()
        .light_record(slot)?;
    let pos = Vec3::new(
        record.pos_radius[0],
        record.pos_radius[1],
        record.pos_radius[2],
    );
    Some((pos, record.pos_radius[3]))
}

#[cfg(test)]
mod tests {
    use super::LightParams;

    fn default_params() -> LightParams {
        LightParams {
            pos: Some([1.0, 2.0, 3.0]),
            radius: Some(5.0),
            color: Some([1.0, 0.8, 0.6]),
            intensity: Some(12.0),
            shadow: Some(false),
            kind: Some("point".to_owned()),
            dir: None,
            inner_angle_deg: None,
            outer_angle_deg: None,
        }
    }

    #[test]
    fn light_params_validate_rejects_nan_negative_and_unknown_kind() {
        assert!(default_params().validate().is_ok());
        assert!(LightParams {
            pos: Some([f32::NAN, 0.0, 0.0]),
            ..default_params()
        }
        .validate()
        .is_err());
        assert!(LightParams {
            color: Some([-0.1, 1.0, 1.0]),
            ..default_params()
        }
        .validate()
        .is_err());
        assert!(LightParams {
            intensity: Some(-1.0),
            ..default_params()
        }
        .validate()
        .is_err());
        assert!(LightParams {
            kind: Some("area".to_owned()),
            ..default_params()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn merge_onto_initializes_default_spot_direction_and_cone_on_point_to_spot() {
        let mut record = super::LightRecord::point([0.0, 2.0, 0.0], 8.0, [1.0, 1.0, 1.0], 10.0, false);
        assert_eq!(record.dir, [0.0; 4]);
        let patch = LightParams {
            pos: None,
            radius: None,
            color: None,
            intensity: None,
            shadow: None,
            kind: Some("spot".to_owned()),
            dir: None,
            inner_angle_deg: None,
            outer_angle_deg: None,
        };
        patch.merge_onto(&mut record);
        assert_eq!(record.light_type(), super::LIGHT_TYPE_SPOT);
        assert_eq!(record.dir, [0.0, -1.0, 0.0, 0.0]);
        assert!(record.cos_inner > record.cos_outer && record.cos_outer > 0.0);
    }
}
