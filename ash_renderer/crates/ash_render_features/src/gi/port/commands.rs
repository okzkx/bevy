//! GI 控制面命令：`gi_set` 参数范围校验（复用唯一真源 [`GI_PARAM_RANGES`]）、
//! 画质档位反查同步与关态常驻表重建。

use bevy::prelude::*;
use serde_json::{json, Value};

use ash_render_core::core::device::context::Context;
use ash_render_core::core::port_error::{
    port_internal as internal_err, port_res as res, port_res_mut as res_mut, PortError,
};
use ash_render_core::feature_pass::RenderFeatureHost;
use crate::gi::config::{
    GiQuality, GiSettings, SurfaceCacheConfig, GI_PARAM_RANGES,
};
use crate::gi::gi_feature::GiFeature;

fn invalid_params(msg: impl Into<String>) -> PortError {
    PortError::invalid_params(msg)
}

/// `gi_set` 参数：所有字段可省（缺省不动）；规格四件只允许在关态改。
#[derive(serde::Deserialize, Default)]
pub struct GiSetParams {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    view: Option<u32>,
    #[serde(default)]
    form: Option<u32>,
    #[serde(default)]
    normal_source: Option<u32>,
    #[serde(default)]
    seed: Option<bool>,
    #[serde(default)]
    defrag_waves: Option<u32>,
    #[serde(default)]
    estimation: Option<bool>,
    #[serde(default)]
    samples: Option<u32>,
    #[serde(default)]
    warmup: Option<u32>,
    #[serde(default)]
    short_hysteresis: Option<f32>,
    #[serde(default)]
    multi_bounce: Option<bool>,
    #[serde(default)]
    budget: Option<u32>,
    #[serde(default)]
    emissive_intensity: Option<f32>,
    #[serde(default)]
    light_samples: Option<u32>,
    #[serde(default)]
    spatial_filter: Option<bool>,
    #[serde(default)]
    spatial_radius: Option<f32>,
    #[serde(default)]
    lookup_samples: Option<u32>,
    #[serde(default)]
    denoise_passes: Option<u32>,
    #[serde(default)]
    upsample_bilinear: Option<bool>,
    #[serde(default)]
    scgi: Option<bool>,
    #[serde(default)]
    gi_intensity: Option<f32>,
    #[serde(default)]
    specular_occlusion: Option<bool>,
    #[serde(default)]
    specular_occlusion_strength: Option<f32>,
    #[serde(default)]
    temporal_filter: Option<bool>,
    #[serde(default)]
    temporal_smoothing: Option<f32>,
    #[serde(default)]
    rotation_stride: Option<u32>,
    #[serde(default)]
    quality: Option<String>,
    #[serde(default)]
    patch_seeding: Option<bool>,
    #[serde(default)]
    bounce_alloc: Option<bool>,
    #[serde(default)]
    force_update: Option<bool>,
    #[serde(default)]
    mask_alpha_test: Option<bool>,
    #[serde(default)]
    auto_volume: Option<bool>,
    #[serde(default)]
    voxel_wire: Option<bool>,
    #[serde(default)]
    voxel_wire_finest_only: Option<bool>,
    #[serde(default)]
    voxel_wire_shrink: Option<f32>,
    #[serde(default)]
    size: Option<f32>,
    #[serde(default)]
    res: Option<u32>,
    #[serde(default)]
    cascades: Option<u32>,
    #[serde(default)]
    capacity: Option<u32>,
}

/// 序列化当前 [`GiSettings`]（供 `gi_set`、`gi_stats` 与 `render_settings_get` 共用）。
pub fn settings_json(s: &GiSettings) -> Value {
    json!({
        "enabled": s.enabled,
        "view": s.view,
        "form": s.form,
        "normal_source": s.normal_source,
        "seed": s.seed,
        "defrag_waves": s.defrag_waves,
        "estimation": s.estimation,
        "samples": s.samples,
        "warmup": s.warmup,
        "short_hysteresis": s.short_hysteresis,
        "multi_bounce": s.multi_bounce,
        "budget": s.budget,
        "emissive_intensity": s.emissive_intensity,
        "light_samples": s.light_samples,
        "spatial_filter": s.spatial_filter,
        "spatial_radius": s.spatial_radius,
        "lookup_samples": s.lookup_samples,
        "denoise_passes": s.denoise_passes,
        "upsample_bilinear": s.upsample_bilinear,
        "scgi": s.scgi,
        "gi_intensity": s.gi_intensity,
        "specular_occlusion": s.specular_occlusion,
        "specular_occlusion_strength": s.specular_occlusion_strength,
        "quality": s.quality.name(),
        "patch_seeding": s.patch_seeding,
        "bounce_alloc": s.bounce_alloc,
        "force_update": s.force_update,
        "mask_alpha_test": s.mask_alpha_test,
        "auto_volume": s.auto_volume,
        "temporal_filter": s.temporal_filter,
        "temporal_smoothing": s.temporal_smoothing,
        "rotation_stride": s.rotation_stride,
        "voxel_wire": s.voxel_wire,
        "voxel_wire_finest_only": s.voxel_wire_finest_only,
        "voxel_wire_shrink": s.voxel_wire_shrink,
        "config": {
            "voxel_min": s.config.voxel_min,
            "res": s.config.res,
            "cascades": s.config.cascades,
            "capacity": s.config.capacity,
            "size": s.config.size(),
        },
    })
}

fn validate_params(p: &GiSetParams) -> Result<(), PortError> {
    let r = &GI_PARAM_RANGES;
    if p.view.is_some_and(|v| v > r.view_max) {
        return Err(invalid_params(
            "view 越界（0 关 / 1 覆盖 / 2 级联 / 3 桶 / 4 rank / 5 心跳 / 6 池水位 / 7 位置偏离 / \
             8 cell 归属 / 9 样本档与稀释 / 10 原始辐照度 / 11 方差 / 12 更新次数 / 13 滤波后世界辐照度 / \
             14 屏幕辐照度 / 15 覆盖率 / 16 cell 分类）",
        ));
    }
    if p.form.is_some_and(|f| f > r.form_max) {
        return Err(invalid_params(
            "form 越界（0 覆盖图 / 1 覆盖图+方片 / 2 只方片）",
        ));
    }
    if p.normal_source.is_some_and(|n| n > r.normal_source_max) {
        return Err(invalid_params(
            "normal_source 越界（0 平面法线 / 1 着色法线）",
        ));
    }
    if p.defrag_waves
        .is_some_and(|w| !r.defrag_waves.contains(&w))
    {
        return Err(invalid_params("defrag_waves 越界（0..=16）"));
    }
    if p.samples.is_some_and(|v| !r.sample_tiers.contains(&v)) {
        return Err(invalid_params("samples 只取 1/2/4/8"));
    }
    if p.warmup.is_some_and(|v| !r.warmup_tiers.contains(&v)) {
        return Err(invalid_params("warmup 只取 1/2/4/8"));
    }
    if p.short_hysteresis
        .is_some_and(|v| !r.short_hysteresis.contains(&v))
    {
        return Err(invalid_params("short_hysteresis 越界（0.5..=0.99）"));
    }
    if p.budget.is_some_and(|v| v < r.budget_min) {
        return Err(invalid_params("budget 必须 > 0"));
    }
    if p.light_samples
        .is_some_and(|v| !r.light_samples.contains(&v))
    {
        return Err(invalid_params(format!(
            "light_samples 越界（{}..={}）",
            r.light_samples.start(),
            r.light_samples.end(),
        )));
    }
    if p.emissive_intensity
        .is_some_and(|v| !(v.is_finite() && v >= r.emissive_intensity_min))
    {
        return Err(invalid_params("emissive_intensity 必须为 ≥ 0 的有限数"));
    }
    if p.spatial_radius
        .is_some_and(|v| !r.spatial_radius.contains(&v))
    {
        return Err(invalid_params("spatial_radius 越界（0..=8，体素倍数）"));
    }
    if p.temporal_smoothing
        .is_some_and(|v| !r.temporal_smoothing.contains(&v))
    {
        return Err(invalid_params("temporal_smoothing 越界（0..=1）"));
    }
    if p.rotation_stride
        .is_some_and(|v| !r.rotation_stride.contains(&v))
    {
        return Err(invalid_params("rotation_stride 越界（1..=8）"));
    }
    if p.lookup_samples
        .is_some_and(|v| !r.lookup_samples.contains(&v))
    {
        return Err(invalid_params("lookup_samples 越界（1..=16）"));
    }
    if p.quality
        .as_deref()
        .is_some_and(|name| GiQuality::parse(name).is_none())
    {
        return Err(invalid_params(
            "quality 只取 low / medium / high / ultra / custom",
        ));
    }
    if p.denoise_passes
        .is_some_and(|v| !r.denoise_passes.contains(&v))
    {
        return Err(invalid_params("denoise_passes 越界（0..=4）"));
    }
    if p.gi_intensity
        .is_some_and(|v| !r.gi_intensity.contains(&v))
    {
        return Err(invalid_params("gi_intensity 越界（0.0..=4.0）"));
    }
    if p.specular_occlusion_strength
        .is_some_and(|v| !r.specular_occlusion_strength.contains(&v))
    {
        return Err(invalid_params(
            "specular_occlusion_strength 越界（0.0..=1.0）",
        ));
    }
    if p.voxel_wire_shrink
        .is_some_and(|v| !r.voxel_wire_shrink.contains(&v))
    {
        return Err(invalid_params("voxel_wire_shrink 越界（0.0..=0.5）"));
    }
    Ok(())
}

/// 校验并应用 `gi_set` 参数，必要时在关态重建常驻表。
///
/// # Errors
/// 参数越界、规格在开态被改、规格非法或重建表失败。
pub fn apply_gi_settings(p: GiSetParams, world: &mut World) -> Result<Value, PortError> {
    validate_params(&p)?;
    let current = *res::<GiSettings>(world)?;
    let config_change =
        p.size.is_some() || p.res.is_some() || p.cascades.is_some() || p.capacity.is_some();
    if config_change {
        if current.enabled || p.enabled == Some(true) {
            return Err(invalid_params(
                "Volume/池规格只能在关态修改：先 {\"enabled\": false}，改完再开",
            ));
        }
        let res_value = p.res.unwrap_or(current.config.res);
        let cascades = p.cascades.unwrap_or(current.config.cascades);
        let capacity = p.capacity.unwrap_or(current.config.capacity);
        let config = match p.size {
            Some(size) => SurfaceCacheConfig::from_size(size, res_value, cascades, capacity),
            None => SurfaceCacheConfig {
                voxel_min: current.config.voxel_min,
                res: res_value,
                cascades,
                capacity,
            },
        };
        let problems = config.problems();
        if !problems.is_empty() {
            return Err(invalid_params(format!("规格非法：{}", problems.join("；"))));
        }
        if config != current.config {
            {
                let ctx = res::<Context>(world)?;
                unsafe { ctx.device.device_wait_idle() }
                    .map_err(internal_err("GI 表重建前排空失败"))?;
            }
            world.resource_scope(
                |world, mut host: Mut<RenderFeatureHost>| -> Result<(), PortError> {
                    let ctx = res::<Context>(world)?;
                    let gi = host
                        .feature_mut::<GiFeature>()
                        .ok_or_else(|| PortError::internal("RenderFeatureHost 中缺少 GiFeature"))?;
                    gi.rebuild_table(ctx, config)
                        .map_err(internal_err("GI 表重建失败"))
                },
            )?;
            let mut settings = res_mut::<GiSettings>(world)?;
            settings.config = config;
            if p.size.is_some() || p.cascades.is_some() {
                settings.auto_volume = false;
            }
        }
    }
    let mut settings = res_mut::<GiSettings>(world)?;
    if let Some(quality) = p.quality.as_deref().and_then(GiQuality::parse) {
        quality.apply(&mut settings);
    }
    if let Some(v) = p.enabled {
        settings.enabled = v;
    }
    if let Some(v) = p.view {
        settings.view = v;
    }
    if let Some(v) = p.form {
        settings.form = v;
    }
    if let Some(v) = p.normal_source {
        settings.normal_source = v;
    }
    if let Some(v) = p.seed {
        settings.seed = v;
    }
    if let Some(v) = p.defrag_waves {
        settings.defrag_waves = v;
    }
    if let Some(v) = p.estimation {
        settings.estimation = v;
    }
    if let Some(v) = p.samples {
        settings.samples = v;
    }
    if let Some(v) = p.warmup {
        settings.warmup = v;
    }
    if let Some(v) = p.short_hysteresis {
        settings.short_hysteresis = v;
    }
    if let Some(v) = p.multi_bounce {
        settings.multi_bounce = v;
    }
    if let Some(v) = p.budget {
        settings.budget = v;
    }
    if let Some(v) = p.emissive_intensity {
        settings.emissive_intensity = v;
    }
    if let Some(v) = p.light_samples {
        settings.light_samples = v;
    }
    if let Some(v) = p.spatial_filter {
        settings.spatial_filter = v;
    }
    if let Some(v) = p.spatial_radius {
        settings.spatial_radius = v;
    }
    if let Some(v) = p.temporal_filter {
        settings.temporal_filter = v;
    }
    if let Some(v) = p.temporal_smoothing {
        settings.temporal_smoothing = v;
    }
    if let Some(v) = p.rotation_stride {
        settings.rotation_stride = v;
    }
    if let Some(v) = p.lookup_samples {
        settings.lookup_samples = v;
    }
    if let Some(v) = p.denoise_passes {
        settings.denoise_passes = v;
    }
    if let Some(v) = p.upsample_bilinear {
        settings.upsample_bilinear = v;
    }
    if let Some(v) = p.scgi {
        settings.scgi = v;
    }
    if let Some(v) = p.gi_intensity {
        settings.gi_intensity = v;
    }
    if let Some(v) = p.specular_occlusion {
        settings.specular_occlusion = v;
    }
    if let Some(v) = p.specular_occlusion_strength {
        settings.specular_occlusion_strength = v;
    }
    if let Some(v) = p.patch_seeding {
        settings.patch_seeding = v;
    }
    if let Some(v) = p.bounce_alloc {
        settings.bounce_alloc = v;
    }
    if let Some(v) = p.force_update {
        settings.force_update = v;
    }
    if let Some(v) = p.mask_alpha_test {
        settings.mask_alpha_test = v;
    }
    if let Some(v) = p.auto_volume {
        settings.auto_volume = v;
    }
    if let Some(v) = p.voxel_wire {
        settings.voxel_wire = v;
    }
    if let Some(v) = p.voxel_wire_finest_only {
        settings.voxel_wire_finest_only = v;
    }
    if let Some(v) = p.voxel_wire_shrink {
        settings.voxel_wire_shrink = v;
    }
    let explicit_custom = p
        .quality
        .as_deref()
        .and_then(GiQuality::parse)
        .is_some_and(|q| q == GiQuality::Custom);
    if !explicit_custom {
        settings.sync_quality_tag();
    }
    let effective = *settings;
    Ok(settings_json(&effective))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gi::resources::GI_LIGHT_SAMPLE_CAPACITY;

    fn world_with_gi(settings: GiSettings) -> World {
        let mut world = World::new();
        world.insert_resource(settings);
        world
    }

    #[test]
    fn rejects_out_of_range_parameters_atomically() {
        let mut world = world_with_gi(GiSettings::default());
        let cases: &[(&str, GiSetParams)] = &[
            (
                "view",
                GiSetParams {
                    view: Some(99),
                    ..Default::default()
                },
            ),
            (
                "samples",
                GiSetParams {
                    samples: Some(3),
                    ..Default::default()
                },
            ),
            (
                "light_samples",
                GiSetParams {
                    light_samples: Some(GI_LIGHT_SAMPLE_CAPACITY + 1),
                    ..Default::default()
                },
            ),
            (
                "short_hysteresis",
                GiSetParams {
                    short_hysteresis: Some(0.1),
                    ..Default::default()
                },
            ),
            (
                "quality",
                GiSetParams {
                    quality: Some("mythic".to_owned()),
                    ..Default::default()
                },
            ),
            (
                "emissive_intensity",
                GiSetParams {
                    emissive_intensity: Some(f32::NAN),
                    ..Default::default()
                },
            ),
        ];
        for (needle, params) in cases {
            let p: GiSetParams = serde_json::from_value(json!({
                "view": params.view,
                "samples": params.samples,
                "light_samples": params.light_samples,
                "short_hysteresis": params.short_hysteresis,
                "quality": params.quality,
                "emissive_intensity": params.emissive_intensity,
            }))
            .unwrap_or_default();
            let err = apply_gi_settings(
                GiSetParams {
                    enabled: Some(false),
                    emissive_intensity: params.emissive_intensity,
                    ..p
                },
                &mut world,
            )
            .expect_err("越界参数必须被拒");
            assert!(
                err.to_string().contains(needle),
                "错误应指明字段 {needle}，实际：{err}"
            );
            assert!(
                world.resource::<GiSettings>().enabled,
                "校验失败不得半途改写 enabled"
            );
        }
    }

    #[test]
    fn rejects_config_changes_while_enabled() {
        let mut world = world_with_gi(GiSettings::default());
        let err = apply_gi_settings(
            GiSetParams {
                res: Some(48),
                ..Default::default()
            },
            &mut world,
        )
        .expect_err("开态修改规格必须被拒");
        assert!(err.to_string().contains("关态修改"));

        // 即使当前为关态，同笔请求同时 enabled=true + 改规格也必须被拒。
        world.resource_mut::<GiSettings>().enabled = false;
        let err = apply_gi_settings(
            GiSetParams {
                enabled: Some(true),
                capacity: Some(32768),
                ..Default::default()
            },
            &mut world,
        )
        .expect_err("同笔开启并修改规格必须被拒");
        assert!(err.to_string().contains("关态修改"));
    }

    #[test]
    fn quality_preset_overrides_and_falls_back_to_custom() {
        let mut world = world_with_gi(GiSettings::default());
        let snap = apply_gi_settings(
            GiSetParams {
                quality: Some("high".to_owned()),
                ..Default::default()
            },
            &mut world,
        )
        .expect("切换 high 档成功");
        assert_eq!(snap["quality"], "high");
        assert_eq!(snap["samples"], 4);
        assert_eq!(snap["config"]["res"], 48);

        // 单独微调一项档位字段必须自动回退为 custom。
        let snap2 = apply_gi_settings(
            GiSetParams {
                denoise_passes: Some(0),
                ..Default::default()
            },
            &mut world,
        )
        .expect("微调去噪遍数成功");
        assert_eq!(snap2["quality"], "custom");
        assert_eq!(snap2["denoise_passes"], 0);
    }
}
