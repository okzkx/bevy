//! SCGI 目标图单元测试（从 `targets.rs` 分离保持单文件精炼）。

use super::*;

const FILTER_SHADERS: [&str; 2] = [
    include_str!("../../../../../shaders/scene/gi/screen/denoise.wgsl"),
    include_str!("../../../../../shaders/scene/gi/screen/upsample.wgsl"),
];

#[test]
fn low_extent_and_resize_extents_match() {
    assert_eq!(
        low_extent(vk::Extent2D { width: 1920, height: 1080 }),
        vk::Extent2D { width: 480, height: 270 }
    );
    let a = vk::Extent2D { width: 1921, height: 1081 };
    let b = vk::Extent2D { width: 1922, height: 1082 };
    let low = low_extent(a);
    assert!(target_extents_match(low, a, a));
    assert!(!target_extents_match(low, a, b));
    assert_eq!(SCGI_IRRADIANCE_BYTES, 8);
}

#[test]
fn full_color_l1_and_filtering_contracts_hold() {
    let shader = include_str!("../../../../../shaders/common/gi/compression.wgsl");
    assert!(shader.contains("const L1_ZERO_CODE: f32 = 128.0 / 255.0;"));
    assert!(shader.contains("const SCGI_INTERNAL_MISS_COV: f32 = -1.0;"));
    assert!(!shader.contains("fn scgi_stable_guide_normal("));
    assert!(shader.contains("fn l1_encode_rgb("));
    assert!(shader.contains("fn l1_decode_rgb("));
    assert!(shader.contains("ratio * L1_ENCODE_SCALE + vec3f(L1_ZERO_CODE)"));
    assert!(shader.contains("(encoded - vec3f(L1_ZERO_CODE)) / L1_ENCODE_SCALE"));
    // 校验 128/255 零点经 8-bit UNORM 量化后再解码往返零漂移。
    let zero_code = 128.0_f32 / 255.0;
    let q = (zero_code * 255.0).round() / 255.0;
    assert_eq!(q - zero_code, 0.0);
    for s in FILTER_SHADERS {
        assert!(s.contains("@compute @workgroup_size(8, 8)"));
        assert!(s.contains("l1_decode_rgb(sample_l1x, sample_l0.xyz)"));
        assert!(s.contains("valid_weight_sum / attempted_weight"));
    }
    assert!(FILTER_SHADERS[0].contains("center_l0.w == 0.0"));
    assert!(FILTER_SHADERS[0].contains("sample_l0.w < 0.0"));
    assert!(FILTER_SHADERS[1].contains("var<workgroup> lds_gpos: array<vec4f, 16>;"));
    assert!(FILTER_SHADERS[1].contains("let low_pos = (vec2f(pixel) - vec2f(1.0)) * 0.25;"));
    assert!(FILTER_SHADERS[1].contains("scgi_upsample_weight_scaled("));
    assert!(FILTER_SHADERS[1].contains("attempted_weight <= 1e-4 && best_score > 0.0"));
}

#[test]
fn per_pixel_sky_openness_energy_conservation_and_ssao_denoise_contracts_hold() {
    let est = include_str!("../../../../../shaders/scene/gi/estimate/estimation.wgsl");
    let gather = include_str!("../../../../../shaders/scene/gi/screen/screen_gather.wgsl");
    let temp = include_str!("../../../../../shaders/scene/gi/screen/screen_temporal.wgsl");
    let denoise = FILTER_SHADERS[0];
    let upsample = FILTER_SHADERS[1];
    let composite = include_str!("../../../../../shaders/scene/lighting/gbuffer_composite.wgsl");
    let refl = include_str!("../../../../../shaders/scene/reflection/reflection_composite.wgsl");
    let trans = include_str!("../../../../../shaders/scene/transparent/transparent_forward.wgsl");
    let ssao_denoise = include_str!("../../../../../shaders/scene/ssao/ssao_denoise.wgsl");
    let ssao_up = include_str!("../../../../../shaders/scene/ssao/ssao_upsample.wgsl");

    assert!(est.contains("patch_statistics[patch_idx].variance = vec4f(new_rel_var, new_sky_vis);"));
    assert!(gather.contains("clamp(patch_statistics[patch_slot].variance.w, 0.0, 1.0)"));
    assert!(temp.contains("final_sky_open"));
    assert!(denoise.contains("out_sky_open"));
    assert!(upsample.contains("@group(2) @binding(19) var scgi_sky_open_out: texture_storage_2d<r32float, write>;"));
    assert!(composite.contains("@group(5) @binding(2) var scgi_sky_open: texture_2d<f32>;"));
    assert!(composite.contains("let k_d_env = max(vec3f(1.0) - f_env, vec3f(0.0));"));
    assert!(composite.contains("let sky_macro = smoothstep(0.01, 0.15, pixel_sky_open) * sqrt(pixel_sky_open);"));
    assert!(composite.contains("let direct_ao = mix(1.0, ao, clamp(frame.direct_ao_strength, 0.0, 1.0));"));
    assert!(composite.contains("ibl_local_specular_occlusion(no_v_ibl, p_ibl, occlusion, ao)"));
    assert!(refl.contains("no_v,\n                    p_ibl,\n                    matparam.g,"));
    assert!(refl.contains("frame.ibl_enabled == 0u || so_strength > 0.0"));
    assert!(trans.contains("@group(6) @binding(0) var<storage, read> cell_patch: array<u32>;"));
    assert!(trans.contains("scgi_indoor_specular(gi_irr, gi_intensity, ibl_f_env, indoor_weight)"));
    assert!(ssao_denoise.contains("@group(2) @binding(2) var ao_half_out: texture_storage_2d<r32float, write>;"));
    assert!(ssao_up.contains("@group(2) @binding(2) var ao_half_tex: texture_storage_2d<r32float, read>;"));
    let alloc = include_str!("../../../../../shaders/scene/gi/cache/patch_alloc.wgsl");
    assert!(alloc.contains("patch_statistics[slot].variance = vec4f(0.0, 0.0, 0.0, seed.sky_open);"));
    let evict = include_str!("../../../../../shaders/scene/gi/cache/eviction.wgsl");
    assert!(evict.contains("let drift_limit = max(0.15, rel_sigma * ema_sigma_scale * 2.5);"));
}

#[test]
fn debug_view_war_barrier_and_l1_decode_contracts_hold() {
    use crate::gi::port::stats::decode_l1_axis;
    use crate::gi::resources::{GI_LIGHT_SAMPLE_CAPACITY, COUNTER_SCREEN_SEED_ATTEMPTS};
    use crate::gi::config::GI_PARAM_RANGES;

    assert!(*GI_PARAM_RANGES.light_samples.end() <= GI_LIGHT_SAMPLE_CAPACITY);
    assert_eq!(COUNTER_SCREEN_SEED_ATTEMPTS, 4);

    // 验证 L1 8-bit UNORM 物理还原往返：128 码点严格归零，偏置线性映射 [-2, 2] * l0。
    let l0 = [100.0_f32, 200.0, 50.0];
    assert_eq!(decode_l1_axis(&[128, 128, 128, 0], l0), [0.0, 0.0, 0.0]);
    let pos = decode_l1_axis(&[192, 64, 128, 0], l0);
    assert!((pos[0] - 100.0 * (64.0 / 255.0) * 4.0).abs() < 1e-3);
    assert!((pos[1] + 200.0 * (64.0 / 255.0) * 4.0).abs() < 1e-3);
    assert_eq!(pos[2], 0.0);

    let dbg = include_str!("../../../../../shaders/common/gi/debug.wgsl");
    let view = include_str!("../../../../../shaders/scene/gi/debug/patch_view.wgsl");
    let frame_draw = include_str!("../passes/frame_draw.rs");
    let alloc = include_str!("../../../../../shaders/scene/gi/cache/patch_alloc.wgsl");
    assert!(dbg.contains("fn irradiance_alert_color("));
    assert!(dbg.contains("if (patch_index == INVALID_PATCH)"));
    assert!(view.contains("fn classify_irradiance_alert("));
    assert!(view.contains("fn load_active_world_irradiance("));
    assert!(view.contains("if (push.irradiance_source == 1u)"));
    assert!(view.contains("if (push.view == 13u)"));
    assert!(view.contains("display_to_linear(vec3f(clamp(irr.a, 0.0, 1.0)))"));
    assert!(alloc.contains("atomicAdd(&counters[4], 1u);"));
    assert!(frame_draw.contains("vk::PipelineStageFlags::VERTEX_SHADER"));
    assert!(frame_draw.contains("vk::PipelineStageFlags::FRAGMENT_SHADER"));
}
