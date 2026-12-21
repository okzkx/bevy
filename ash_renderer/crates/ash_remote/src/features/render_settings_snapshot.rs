//! 全局渲染设置无副作用只读快照：`ash_renderer/render_settings_get`。
//!
//! 一次返回着色模式、Bloom/Tonemap、SMAA、曝光、剔除/遮挡/LOD、阴影、IBL、SCGI、
//! SSAO、SSR、程序化天空、光线求交、颜色校验、显示域校色、光源 Gizmo/描边、帧率同步
//! 与流送上传预算的当前值，供外置编辑器连接首帧同步全部控件，零写入副作用。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use ash_render_base::{
    post_config::{ExposureMode, TodKeyframe, TonemapCurve},
    post_port::read_exposure_snapshot,
    BloomSettings, ColorGradingSettings, ColorScopeSettings, CullDiagnostics, CullSettings,
    FrameSyncSettings, LightGizmoSettings, OcclusionSettings, OutlineSettings, RayTracingSettings,
    SmaaSettings,
};
use ash_render_core::{ExposureSettings, LodSettings, RenderMode};
use ash_render_features::{
    GiQuality, GiSettings, IblSettings, ReflectionSettings, ShadowSettings, SkySettings,
    SsaoSettings,
};
use ash_scene::{AxisGizmoSettings, UploadBudgetSettings};

fn curve_name(curve: TonemapCurve) -> &'static str {
    match curve {
        TonemapCurve::Narkowicz => "narkowicz",
        TonemapCurve::FilamentAces => "filament",
    }
}

fn exposure_mode_name(mode: ExposureMode) -> &'static str {
    match mode {
        ExposureMode::Manual => "manual",
        ExposureMode::Auto => "auto",
    }
}

fn gi_quality_name(q: GiQuality) -> &'static str {
    match q {
        GiQuality::Low => "low",
        GiQuality::Medium => "medium",
        GiQuality::High => "high",
        GiQuality::Ultra => "ultra",
        GiQuality::Custom => "custom",
    }
}

fn keyframe_json(k: &TodKeyframe) -> Value {
    json!({
        "elevation_deg": k.elevation_deg,
        "temperature_k": k.temperature_k,
        "ev": k.ev,
        "contrast": k.contrast,
        "saturation": k.saturation,
    })
}

fn bloom_json(s: &BloomSettings) -> Value {
    json!({
        "enabled": s.enabled,
        "strength": s.strength,
        "tonemap": s.tonemap,
        "curve": curve_name(s.curve),
        "gain": s.gain,
        "tonemap_strength": s.tonemap_strength,
    })
}

fn shadow_json(s: &ShadowSettings) -> Value {
    json!({
        "enabled": s.enabled,
        "quality": s.quality.as_str(),
        "force_update": s.force_update,
        "shadow_distance": s.shadow_distance,
        "sun_angular_radius_deg": s.sun_angular_radius_deg,
        "mask_cascades": s.mask_cascades,
        "min_caster_texels": s.min_caster_texels,
        "backface_culling": s.backface_culling,
        "contact_shadows": s.contact_shadows,
        "contact_length": s.contact_length,
        "contact_thickness": s.contact_thickness,
        "denoise": s.denoise,
        "transparent_receive": s.transparent_receive,
        "debug_mode": s.debug_mode.as_str(),
        "debug_slice": s.debug_slice,
        "backend": s.backend.as_str(),
    })
}

fn gi_json(s: &GiSettings) -> Value {
    json!({
        "enabled": s.enabled,
        "quality": gi_quality_name(s.quality),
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
        "temporal_filter": s.temporal_filter,
        "temporal_smoothing": s.temporal_smoothing,
        "rotation_stride": s.rotation_stride,
        "lookup_samples": s.lookup_samples,
        "denoise_passes": s.denoise_passes,
        "upsample_bilinear": s.upsample_bilinear,
        "scgi": s.scgi,
        "gi_intensity": s.gi_intensity,
        "specular_occlusion": s.specular_occlusion,
        "specular_occlusion_strength": s.specular_occlusion_strength,
        "patch_seeding": s.patch_seeding,
        "bounce_alloc": s.bounce_alloc,
        "mask_alpha_test": s.mask_alpha_test,
        "force_update": s.force_update,
        "auto_volume": s.auto_volume,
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

fn sky_json(s: &SkySettings) -> Value {
    json!({
        "enabled": s.enabled,
        "intensity": s.intensity,
        "planet_radius": s.planet_radius,
        "atmosphere_height": s.atmosphere_height,
        "rayleigh": s.rayleigh_scattering,
        "rayleigh_scale_height": s.rayleigh_scale_height,
        "mie": s.mie_scattering,
        "mie_scale_height": s.mie_scale_height,
        "mie_anisotropy": s.mie_anisotropy,
        "ozone": s.ozone_absorption,
        "ozone_center": s.ozone_center,
        "ozone_width": s.ozone_width,
        "ground_albedo": s.ground_albedo,
        "sun_gain": s.sun_gain,
        "sun_radius": s.sun_radius,
        "uniform_enabled": s.uniform_enabled,
        "uniform_radiance": s.uniform_radiance,
    })
}

fn grading_json(s: &ColorGradingSettings) -> Value {
    json!({
        "enabled": s.enabled,
        "strength": s.strength,
        "temperature_k": s.temperature_k,
        "tint": s.tint,
        "contrast": s.contrast,
        "contrast_pivot": s.contrast_pivot,
        "saturation": s.saturation,
        "ev_offset": s.ev_offset,
        "lift": s.lift,
        "gamma": s.gamma,
        "gain": s.gain,
        "auto_wb": {
            "enabled": s.auto_wb.enabled,
            "strength": s.auto_wb.strength,
            "limit": s.auto_wb.limit,
            "rate": s.auto_wb.rate,
            "mood_gate_low_deg": s.auto_wb.mood_gate_low_deg,
            "mood_gate_high_deg": s.auto_wb.mood_gate_high_deg,
        },
        "tod": {
            "enabled": s.tod.enabled,
            "keyframes": s.tod.keyframes.iter().map(keyframe_json).collect::<Vec<_>>(),
        },
    })
}

/// 组装全量渲染设置只读快照（供 `render_settings_get` 与 `editor_snapshot` 共用）。
pub(crate) fn render_settings_json(world: &mut World) -> Value {
    let mode = world
        .get_resource::<RenderMode>()
        .copied()
        .unwrap_or(RenderMode::Lambert);
    let render_modes: Vec<&'static str> = RenderMode::ALL.iter().map(|m| m.label()).collect();

    let bloom = world
        .get_resource::<BloomSettings>()
        .copied()
        .unwrap_or_default();
    let smaa = world
        .get_resource::<SmaaSettings>()
        .copied()
        .unwrap_or_default();

    let exposure = match read_exposure_snapshot(world) {
        Ok(snap) => json!({
            "mode": exposure_mode_name(snap.settings.mode),
            "key": snap.settings.key,
            "min_scale": snap.settings.min_scale,
            "max_scale": snap.settings.max_scale,
            "rate_brighten": snap.settings.rate_brighten,
            "rate_darken": snap.settings.rate_darken,
            "adapted_log2": snap.state.adapted_log2,
            "scale": snap.state.scale,
            "avg_log2": snap.state.avg_log2,
            "initialized": snap.state.initialized,
        }),
        Err(_) => {
            let s = world
                .get_resource::<ExposureSettings>()
                .copied()
                .unwrap_or_default();
            json!({
                "mode": exposure_mode_name(s.mode),
                "key": s.key,
                "min_scale": s.min_scale,
                "max_scale": s.max_scale,
                "rate_brighten": s.rate_brighten,
                "rate_darken": s.rate_darken,
            })
        }
    };

    let cull = world
        .get_resource::<CullSettings>()
        .copied()
        .unwrap_or_default();
    let cull_diag = world
        .get_resource::<CullDiagnostics>()
        .copied()
        .unwrap_or_default();
    let occlusion = world
        .get_resource::<OcclusionSettings>()
        .copied()
        .unwrap_or_default();
    let lod = world
        .get_resource::<LodSettings>()
        .copied()
        .unwrap_or_default();
    let shadow = world
        .get_resource::<ShadowSettings>()
        .cloned()
        .unwrap_or_default();
    let ibl = world
        .get_resource::<IblSettings>()
        .copied()
        .unwrap_or_default();
    let gi = world
        .get_resource::<GiSettings>()
        .copied()
        .unwrap_or_default();
    let ssao = world
        .get_resource::<SsaoSettings>()
        .copied()
        .unwrap_or_default();
    let ssr = world
        .get_resource::<ReflectionSettings>()
        .copied()
        .unwrap_or_default();
    let sky = world
        .get_resource::<SkySettings>()
        .copied()
        .unwrap_or_default();
    let ray_tracing = world.get_resource::<RayTracingSettings>().map(|s| {
        json!({
            "supported": true,
            "enabled": s.enabled,
            "debug": s.debug,
            "view": s.view,
        })
    });
    let color_scope = world
        .get_resource::<ColorScopeSettings>()
        .copied()
        .unwrap_or_default();
    let grading = world
        .get_resource::<ColorGradingSettings>()
        .cloned()
        .unwrap_or_default();
    let light_gizmo = world
        .get_resource::<LightGizmoSettings>()
        .copied()
        .unwrap_or_default();
    let outline = world
        .get_resource::<OutlineSettings>()
        .copied()
        .unwrap_or_default();
    let axis_gizmo = world
        .get_resource::<AxisGizmoSettings>()
        .copied()
        .unwrap_or_default();
    let (frame_sync_enabled, frame_sync_refresh) = world
        .get_resource::<FrameSyncSettings>()
        .map_or((false, None), |fs| (fs.enabled, fs.refresh_millihertz));
    let upload_budget = world
        .get_resource::<UploadBudgetSettings>()
        .copied()
        .unwrap_or_default();

    json!({
        "render_mode": mode.label(),
        "render_modes": render_modes,
        "bloom": bloom_json(&bloom),
        "smaa": { "enabled": smaa.enabled },
        "exposure": exposure,
        "cull": {
            "enabled": cull.enabled,
            "panel_active": cull_diag.panel_active,
            "remote_lease_active": cull_diag.remote_lease_active(),
            "effective_panel_active": cull_diag.effective_panel_active(),
        },
        "occlusion": { "enabled": occlusion.enabled },
        "lod": {
            "enabled": lod.enabled,
            "threshold_px": lod.threshold_px,
            "hysteresis": lod.hysteresis,
        },
        "shadow": shadow_json(&shadow),
        "ibl": {
            "enabled": ibl.enabled,
            "intensity": ibl.intensity,
            "mode": ibl.mode,
            "diffuse_mode": IblSettings::mode_name(ibl.mode),
        },
        "gi": gi_json(&gi),
        "ssao": {
            "enabled": ssao.enabled,
            "radius_m": ssao.radius_m,
            "bias": ssao.bias,
            "intensity": ssao.intensity,
            "steps": ssao.steps,
            "full_res": ssao.full_res,
            "freeze_rotation": ssao.freeze_rotation,
        },
        "ssr": {
            "enabled": ssr.enabled,
            "steps": ssr.steps,
            "max_distance_m": ssr.max_distance_m,
            "thickness_m": ssr.thickness_m,
            "roughness_cutoff": ssr.roughness_cutoff,
            "edge_fade": ssr.edge_fade,
            "intensity": ssr.intensity,
            "temporal": ssr.temporal,
            "temporal_weight": ssr.temporal_weight,
            "scale": ssr.scale,
        },
        "sky": sky_json(&sky),
        "ray_tracing": ray_tracing.unwrap_or_else(|| json!({
            "supported": false,
            "enabled": false,
            "debug": false,
            "view": 0,
        })),
        "color_scope": {
            "enabled": color_scope.enabled,
            "once": color_scope.once,
        },
        "color_grading": grading_json(&grading),
        "light_gizmo": {
            "enabled": light_gizmo.enabled,
            "show_directional": light_gizmo.show_directional,
            "show_point": light_gizmo.show_point,
            "show_spot": light_gizmo.show_spot,
            "show_emissive": light_gizmo.show_emissive,
            "show_range": light_gizmo.show_range,
            "show_badges": light_gizmo.show_badges,
            "occluded_alpha": light_gizmo.occluded_alpha,
            "emissive_power_threshold_ratio": light_gizmo.emissive_power_threshold_ratio,
            "emissive_min_power": light_gizmo.emissive_min_power,
        },
        "outline": {
            "enabled": outline.enabled,
            "width_px": outline.width_px,
            "color_srgb": outline.color_srgb,
            "occluded_alpha": outline.occluded_alpha,
        },
        "axis_gizmo": {
            "show_camera": axis_gizmo.show_camera,
            "show_light": axis_gizmo.show_light,
        },
        "frame_sync": {
            "enabled": frame_sync_enabled,
            "refresh_millihertz": frame_sync_refresh,
        },
        "upload_budget": {
            "enabled": upload_budget.enabled,
            "max_frame_ms": upload_budget.max_frame_ms,
            "max_bytes_per_frame": upload_budget.max_bytes_per_frame,
            "max_meshes_per_frame": upload_budget.max_meshes_per_frame,
            "max_images_per_frame": upload_budget.max_images_per_frame,
            "mip_streaming_enabled": upload_budget.mip_streaming_enabled,
            "tail_max_dim": upload_budget.tail_max_dim,
        },
    })
}

/// `ash_renderer/render_settings_get`：无副作用一次读取全量渲染配置。
#[system]
pub(crate) fn render_settings_get(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    Ok(render_settings_json(world))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_all_settings_without_side_effects() {
        let mut world = World::new();
        world.insert_resource(RenderMode::Normal);
        world.insert_resource(BloomSettings {
            enabled: false,
            strength: 0.12,
            ..Default::default()
        });
        world.insert_resource(SmaaSettings { enabled: false });

        let snap = render_settings_json(&mut world);
        assert_eq!(snap["render_mode"], "normal");
        assert_eq!(snap["render_modes"].as_array().unwrap().len(), 13);
        assert_eq!(snap["bloom"]["enabled"], false);
        assert_eq!(snap["smaa"]["enabled"], false);
        assert_eq!(snap["ray_tracing"]["supported"], false);
        assert_eq!(*world.resource::<RenderMode>(), RenderMode::Normal);
    }
}
