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
