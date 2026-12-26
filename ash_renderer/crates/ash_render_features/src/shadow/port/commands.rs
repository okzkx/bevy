//! 阴影控制面写口：`shadow_set` 与 `shadow_compact_set` 参数应用与唯一范围校验。

use bevy::prelude::World;

use ash_render_core::core::device::context::Context;
use ash_render_core::core::port_error::{port_res as res, port_res_mut as res_mut, PortError};
use ash_render_core::feature_pass::RenderFeatureHost;

use super::super::config::{
    ShadowBackend, ShadowDebugMode, ShadowQuality, ShadowSettings, SHADOW_PARAM_RANGES,
};
use super::super::shadow_feature::ShadowFeature;

/// `shadow_set` 请求参数（增量更新，所有范围校验共用 [`SHADOW_PARAM_RANGES`]）。
#[derive(Default, Clone, Debug)]
pub struct ShadowSetParams {
    pub enabled: Option<bool>,
    pub quality: Option<ShadowQuality>,
    pub force_update: Option<bool>,
    pub shadow_distance: Option<f32>,
    pub sun_angular_radius_deg: Option<f32>,
    pub mask_cascades: Option<u32>,
    pub min_caster_texels: Option<f32>,
    pub backface_culling: Option<bool>,
    pub contact_shadows: Option<bool>,
    pub contact_length: Option<f32>,
    pub contact_thickness: Option<f32>,
    pub denoise: Option<bool>,
    pub transparent_receive: Option<bool>,
    pub debug_mode: Option<ShadowDebugMode>,
    pub debug_slice: Option<u32>,
    pub backend: Option<ShadowBackend>,
}

impl ShadowSetParams {
    fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.quality.is_none()
            && self.force_update.is_none()
            && self.shadow_distance.is_none()
            && self.sun_angular_radius_deg.is_none()
            && self.mask_cascades.is_none()
            && self.min_caster_texels.is_none()
            && self.backface_culling.is_none()
            && self.contact_shadows.is_none()
            && self.contact_length.is_none()
            && self.contact_thickness.is_none()
            && self.denoise.is_none()
            && self.transparent_receive.is_none()
            && self.debug_mode.is_none()
            && self.debug_slice.is_none()
            && self.backend.is_none()
    }
}

/// `shadow_set` 写后返回快照（保留既有顶层字段向后兼容）。
#[derive(Clone, Debug)]
pub struct ShadowSetResult {
    pub enabled: bool,
    pub previous: bool,
    pub force_update: bool,
    pub previous_force_update: bool,
    pub settings: ShadowSettings,
}

/// 设置阴影总开关，返回修改前的值。
pub fn apply_shadow_enabled(world: &mut World, enabled: bool) -> Result<bool, PortError> {
    let mut settings = res_mut::<ShadowSettings>(world)?;
    Ok(std::mem::replace(&mut settings.enabled, enabled))
}

fn check_f32(name: &str, value: f32, (lo, hi): (f32, f32)) -> Result<f32, PortError> {
    if !value.is_finite() || !(lo..=hi).contains(&value) {
        return Err(PortError::invalid_params(format!(
            "{name} 超出范围 [{lo}, {hi}]"
        )));
    }
    Ok(value)
}

fn check_u32(name: &str, value: u32, (lo, hi): (u32, u32)) -> Result<u32, PortError> {
    if !(lo..=hi).contains(&value) {
        return Err(PortError::invalid_params(format!(
            "{name} 超出范围 [{lo}, {hi}]"
        )));
    }
    Ok(value)
}

/// 应用 `shadow_set` 参数：先校验非空与全部字段范围再写入，保证失败时不留半写态。
pub fn apply_shadow_settings(
    world: &mut World,
    params: ShadowSetParams,
) -> Result<ShadowSetResult, PortError> {
    if params.is_empty() {
        return Err(PortError::invalid_params(
            "params 缺失：请至少提供一个可更新的阴影参数字段",
        ));
    }
    let r = SHADOW_PARAM_RANGES;
    let shadow_distance = params
        .shadow_distance
        .map(|v| check_f32("shadow_distance", v, r.shadow_distance))
        .transpose()?;
    let sun_angular_radius_deg = params
        .sun_angular_radius_deg
        .map(|v| check_f32("sun_angular_radius_deg", v, r.sun_angular_radius_deg))
        .transpose()?;
    let mask_cascades = params
        .mask_cascades
        .map(|v| check_u32("mask_cascades", v, r.mask_cascades))
        .transpose()?;
    let min_caster_texels = params
        .min_caster_texels
        .map(|v| check_f32("min_caster_texels", v, r.min_caster_texels))
        .transpose()?;
    let contact_length = params
        .contact_length
        .map(|v| check_f32("contact_length", v, r.contact_length))
        .transpose()?;
    let contact_thickness = params
        .contact_thickness
        .map(|v| check_f32("contact_thickness", v, r.contact_thickness))
        .transpose()?;
    let debug_slice = params
        .debug_slice
        .map(|v| check_u32("debug_slice", v, r.debug_slice))
        .transpose()?;

    let mut settings = res_mut::<ShadowSettings>(world)?;
    let previous = settings.enabled;
    let previous_force_update = settings.force_update;
    // 先套质量档位，再叠单项覆写（支持一次调用切档并微调某项）
    if let Some(quality) = params.quality {
        settings.apply_quality(quality);
    }
    if let Some(enabled) = params.enabled {
        settings.enabled = enabled;
    }
    if let Some(force_update) = params.force_update {
        settings.force_update = force_update;
    }
    if let Some(v) = shadow_distance {
        settings.shadow_distance = v;
    }
    if let Some(v) = sun_angular_radius_deg {
        settings.sun_angular_radius_deg = v;
    }
    if let Some(v) = mask_cascades {
        settings.mask_cascades = v;
    }
    if let Some(v) = min_caster_texels {
        settings.min_caster_texels = v;
    }
    if let Some(v) = params.backface_culling {
        settings.backface_culling = v;
    }
    if let Some(v) = params.contact_shadows {
        settings.contact_shadows = v;
    }
    if let Some(v) = contact_length {
        settings.contact_length = v;
    }
    if let Some(v) = contact_thickness {
        settings.contact_thickness = v;
    }
    if let Some(v) = params.denoise {
        settings.denoise = v;
    }
    if let Some(v) = params.transparent_receive {
        settings.transparent_receive = v;
    }
    if let Some(v) = params.debug_mode {
        settings.debug_mode = v;
    }
    if let Some(v) = debug_slice {
        settings.debug_slice = v;
    }
    if let Some(v) = params.backend {
        settings.backend = v;
    }
    Ok(ShadowSetResult {
        enabled: settings.enabled,
        previous,
        force_update: settings.force_update,
        previous_force_update,
        settings: settings.clone(),
    })
}

/// 切换阴影命令环压缩路径，返回修改前的值。
pub fn apply_shadow_compact(world: &mut World, enabled: bool) -> Result<bool, PortError> {
    if enabled && !res::<Context>(world)?.draw_indirect_count_supported() {
        return Err(PortError::invalid_params(
            "当前设备未启用 drawIndirectCount，无法开启阴影命令压缩",
        ));
    }
    let mut host = res_mut::<RenderFeatureHost>(world)?;
    let gpu = host
        .feature_mut::<ShadowFeature>()
        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 ShadowFeature"))?
        .gpu_mut();
    let previous = gpu.targets().compact();
    gpu.targets_mut().set_compact(enabled);
    gpu.invalidate_cache();
    Ok(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_set_validates_all_fields_before_mutating() {
        let mut world = World::new();
        world.insert_resource(ShadowSettings::default());

        // 空补丁必须拒绝
        assert!(matches!(
            apply_shadow_settings(&mut world, ShadowSetParams::default()),
            Err(PortError::InvalidParams(_))
        ));

        // 非法 shadow_distance 与合法 quality 同传时须整批拒绝，不留半写态
        let err = apply_shadow_settings(
            &mut world,
            ShadowSetParams {
                quality: Some(ShadowQuality::Ultra),
                shadow_distance: Some(999.0),
                ..Default::default()
            },
        );
        assert!(err.is_err());
        let s = world.resource::<ShadowSettings>();
        assert_eq!(s.quality, ShadowQuality::Medium);

        // 先套档位再叠单项覆写
        let res = apply_shadow_settings(
            &mut world,
            ShadowSetParams {
                quality: Some(ShadowQuality::High),
                denoise: Some(false),
                debug_mode: Some(ShadowDebugMode::Cascades),
                debug_slice: Some(2),
                backend: Some(ShadowBackend::RayTraced),
                ..Default::default()
            },
        )
        .expect("合法参数必须生效");
        assert_eq!(res.settings.quality, ShadowQuality::High);
        assert!(!res.settings.denoise);
        assert_eq!(res.settings.debug_mode, ShadowDebugMode::Cascades);
        assert_eq!(res.settings.debug_slice, 2);
        assert_eq!(res.settings.backend, ShadowBackend::RayTraced);
    }
}
