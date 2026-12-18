//! Hi-Z 深度金字塔纯 CPU 数学与半分辨率 Mip 选层公式（零 Vulkan 运行期依赖，单测全覆盖）。

use ash::vk;

/// reverse-Z 遮挡判定：物体"最近角点"的深度值上界小于覆盖区域的最远缓冲表面（tile MIN）
/// → 全身被挡。**等号 = 可见**（宁多画不错杀）。
#[must_use]
pub fn occluded_reverse_z(obj_closest_ndc: f32, tile_min: f32) -> bool {
    obj_closest_ndc < tile_min
}

/// 全分辨率屏幕尺寸 → 半分辨率金字塔基级尺寸（`max(w/2, 1) × max(h/2, 1)`）。
/// 金字塔 mip 0 直接承接全分辨率深度附件 2×2 MIN 归约，彻底消除未写入的全分辨率 mip 0（省 75% VRAM）。
pub fn half_res_extent(screen: vk::Extent2D) -> vk::Extent2D {
    vk::Extent2D {
        width: (screen.width / 2).max(1),
        height: (screen.height / 2).max(1),
    }
}

/// mip 层选择：金字塔从半分辨率（2px tile）起建，因此相比全分辨率公式 `ceil(log2(max_px))`
/// 统一偏移 `-1`，`clamp` 进 `[0, levels - 1]`（mip 0 即原全分辨率 mip 1）。
#[must_use]
pub fn occlusion_mip_level(px_w: f32, px_h: f32, levels: u32) -> u32 {
    if levels == 0 {
        return 0;
    }
    let max_dim = px_w.max(px_h).max(1.0);
    let wanted = bevy::math::ops::log2(max_dim).ceil() as u32;
    wanted.saturating_sub(1).min(levels - 1)
}

#[cfg(test)]
mod tests {
    use super::{half_res_extent, occluded_reverse_z, occlusion_mip_level};
    use ash_render_core::core::asset::image_spec::full_mip_chain;
    use ash::vk;

    /// reverse-Z tile 归约取 MIN（仅作 CPU 参照单测辅助）。
    fn reduce_tile_reverse_z(a: f32, b: f32, c: f32, d: f32) -> f32 {
        a.min(b).min(c).min(d)
    }

    fn reduction_source_range(dst: u32, src_size: u32, dst_size: u32) -> std::ops::Range<u32> {
        let start = dst * 2;
        let end = if dst + 1 == dst_size {
            src_size
        } else {
            (start + 2).min(src_size)
        };
        start..end
    }

    fn reduce_mip_level(source: &[f32], src_dims: [u32; 2], dst_dims: [u32; 2]) -> Vec<f32> {
        let mut output = vec![1.0; (dst_dims[0] * dst_dims[1]) as usize];
        for y in 0..dst_dims[1] {
            for x in 0..dst_dims[0] {
                let xr = reduction_source_range(x, src_dims[0], dst_dims[0]);
                let yr = reduction_source_range(y, src_dims[1], dst_dims[1]);
                let mut minimum = 1.0_f32;
                for sy in yr {
                    for sx in xr.clone() {
                        minimum = minimum.min(source[(sy * src_dims[0] + sx) as usize]);
                    }
                }
                output[(y * dst_dims[0] + x) as usize] = minimum;
            }
        }
        output
    }

    #[test]
    fn reduction_takes_min_for_reverse_z() {
        let tile = reduce_tile_reverse_z(0.2, 0.9, 0.5, 0.3);
        assert_eq!(tile, 0.2, "tile 保守遮挡上界 = 最远表面 = 值最小者");
        assert_eq!(reduce_tile_reverse_z(0.0, 0.0, 0.0, 0.0), 0.0);
    }

    #[test]
    fn odd_mip_reduction_covers_every_source_texel() {
        for src_dims in [[225, 225], [400, 225], [25, 14], [3, 1], [1, 1], [2, 1]] {
            let dst_dims = [(src_dims[0] / 2).max(1), (src_dims[1] / 2).max(1)];
            let source: Vec<f32> = (0..src_dims[0] * src_dims[1])
                .map(|i| (i % 251) as f32 / 251.0)
                .collect();
            let actual = reduce_mip_level(&source, src_dims, dst_dims);
            let mut covered = vec![false; source.len()];
            for y in 0..dst_dims[1] {
                for x in 0..dst_dims[0] {
                    let xr = reduction_source_range(x, src_dims[0], dst_dims[0]);
                    let yr = reduction_source_range(y, src_dims[1], dst_dims[1]);
                    let mut expected = 1.0_f32;
                    for sy in yr {
                        for sx in xr.clone() {
                            let index = (sy * src_dims[0] + sx) as usize;
                            covered[index] = true;
                            expected = expected.min(source[index]);
                        }
                    }
                    assert_eq!(actual[(y * dst_dims[0] + x) as usize], expected);
                }
            }
            assert!(covered.into_iter().all(|covered| covered), "{src_dims:?}");
        }
    }

    #[test]
    fn occlusion_verdict_conservative() {
        assert!(!occluded_reverse_z(0.9, 0.2));
        assert!(occluded_reverse_z(0.1, 0.2));
        assert!(!occluded_reverse_z(0.2, 0.2));
        assert!(!occluded_reverse_z(0.5, 0.0));
        assert!(!occluded_reverse_z(1.3, 0.8));
    }

    #[test]
    fn mip_level_selection() {
        // 半分辨率起建（1600×900 → 基级 800×450，10 级）：所有层号较全分辨率偏移 -1。
        assert_eq!(occlusion_mip_level(1.0, 1.0, 10), 0);
        assert_eq!(occlusion_mip_level(2.0, 2.0, 10), 0);
        assert_eq!(occlusion_mip_level(4.0, 2.0, 10), 1);
        assert_eq!(occlusion_mip_level(128.0, 64.0, 10), 6);
        assert_eq!(occlusion_mip_level(64.0, 128.0, 10), 6);
        assert_eq!(occlusion_mip_level(100.0, 100.0, 10), 6);
        assert_eq!(occlusion_mip_level(4096.0, 4096.0, 10), 9);
        assert_eq!(occlusion_mip_level(0.0, 0.0, 10), 0);
    }

    #[test]
    fn half_res_mip_mapping_matches_full_res_levels_across_range() {
        let screens = [
            (2u32, 2u32),
            (3, 3),
            (1280, 720),
            (1583, 853),
            (1600, 900),
            (1920, 1080),
            (3840, 2160),
            (4096, 4096),
        ];
        for (w, h) in screens {
            let full_levels = full_mip_chain(w, h);
            let half = half_res_extent(vk::Extent2D {
                width: w,
                height: h,
            });
            let half_levels = full_mip_chain(half.width, half.height);
            assert_eq!(half_levels + 1, full_levels, "屏幕 {w}x{h} 应恰少 1 级死 mip 0");

            for size_px in [
                0, 1, 2, 3, 4, 7, 15, 31, 64, 100, 128, 255, 512, 1024, 2048, 4096,
            ] {
                let wanted = bevy::math::ops::log2((size_px as f32).max(1.0)).ceil() as u32;
                let old_level = wanted.clamp(1, full_levels - 1);
                let new_level = occlusion_mip_level(size_px as f32, size_px as f32, half_levels);
                assert_eq!(new_level + 1, old_level, "screen={w}x{h} size={size_px}");
                assert_eq!(
                    (half.width >> new_level).max(1),
                    (w >> old_level).max(1),
                    "width mismatch at {w}x{h} size={size_px}"
                );
                assert_eq!(
                    (half.height >> new_level).max(1),
                    (h >> old_level).max(1),
                    "height mismatch at {w}x{h} size={size_px}"
                );
            }
        }
        let tiny = half_res_extent(vk::Extent2D {
            width: 1,
            height: 1,
        });
        assert_eq!((tiny.width, tiny.height), (1, 1));
        assert_eq!(occlusion_mip_level(1.0, 1.0, 1), 0);
    }
}
