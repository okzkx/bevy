//! SCGI 目标图单元测试（从 `targets.rs` 分离保持单文件精炼）。

use super::*;

const FILTER_SHADERS: [&str; 2] = [
    include_str!("../../../../../shaders/scene/gi/denoise.wgsl"),
    include_str!("../../../../../shaders/scene/gi/upsample.wgsl"),
];

#[test]
fn transition_pool_cleanup_preserves_pending_submission() {
    assert!(transition_pool_can_drop(false, false));
    assert!(transition_pool_can_drop(false, true));
    assert!(!transition_pool_can_drop(true, false));
    assert!(transition_pool_can_drop(true, true));
}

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
    let shader = include_str!("../../../../../shaders/common/gi_compression.wgsl");
    assert!(shader.contains("fn l1_encode_rgb("));
    assert!(shader.contains("fn l1_decode_rgb("));
    assert!(shader.contains("ratio * L1_ENCODE_SCALE + vec3f(0.5)"));
    assert!(shader.contains("(encoded - vec3f(0.5)) / L1_ENCODE_SCALE"));
    for s in FILTER_SHADERS {
        assert!(s.contains("@compute @workgroup_size(8, 8)"));
        assert!(s.contains("l1_decode_rgb(sample_l1x, sample_l0.xyz) * weight"));
        assert!(s.contains("valid_weight_sum / attempted_weight"));
    }
}
