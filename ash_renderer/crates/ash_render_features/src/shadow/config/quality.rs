//! 阴影四档质量画像（Low / Medium / High / Ultra）：单一真源定义每档分辨率、覆盖距离、
//! MASK 级联数、滤波核、远级联错帧周期与接触阴影参数。

use super::settings::ShadowQuality;

/// 单个质量档位的完整静态参数画像。
#[derive(Clone, Copy, Debug)]
pub struct ShadowQualityPreset {
    pub map_size: u32,
    pub shadow_distance: f32,
    pub mask_cascades: u32,
    pub pcss_enabled: bool,
    pub blocker_taps: u32,
    pub pcf_taps: u32,
    /// 各级联动态移动期最大错帧刷新周期（帧）：c0 恒为 1。
    pub refresh_periods: [u32; 4],
    /// 各级联光盒外扩裕量倍率（1.0 = 无外扩，1.2 = +20% 半径供缓存平移缓冲）。
    pub cascade_margins: [f32; 4],
    pub min_caster_texels: f32,
    pub contact_shadows: bool,
    pub contact_steps: u32,
    pub contact_length: f32,
    pub denoise: bool,
    /// 级联间过渡：false = 蓝噪声抖动单次采样（零翻倍），true = 双级平滑混合。
    pub smooth_cascade_blend: bool,
}

impl ShadowQualityPreset {
    #[must_use]
    pub const fn for_tier(tier: ShadowQuality) -> Self {
        match tier {
            ShadowQuality::Low => Self {
                map_size: 1536,
                shadow_distance: 120.0,
                mask_cascades: 1,
                pcss_enabled: false,
                blocker_taps: 0,
                pcf_taps: 4,
                refresh_periods: [1, 2, 4, 8],
                cascade_margins: [1.0, 1.12, 1.14, 1.15],
                min_caster_texels: 1.5,
                contact_shadows: false,
                contact_steps: 0,
                contact_length: 0.2,
                denoise: false,
                smooth_cascade_blend: false,
            },
            ShadowQuality::Medium => Self {
                map_size: 3072,
                shadow_distance: 200.0,
                mask_cascades: 3,
                pcss_enabled: true,
                blocker_taps: 12,
                pcf_taps: 12,
                refresh_periods: [1, 2, 4, 6],
                cascade_margins: [1.0, 1.10, 1.12, 1.14],
                min_caster_texels: 0.75,
                contact_shadows: true,
                contact_steps: 10,
                contact_length: 0.25,
                denoise: true,
                smooth_cascade_blend: true,
            },
            ShadowQuality::High => Self {
                map_size: 3072,
                shadow_distance: 260.0,
                mask_cascades: 3,
                pcss_enabled: true,
                blocker_taps: 16,
                pcf_taps: 16,
                refresh_periods: [1, 1, 3, 5],
                cascade_margins: [1.0, 1.10, 1.12, 1.14],
                min_caster_texels: 0.50,
                contact_shadows: true,
                contact_steps: 12,
                contact_length: 0.30,
                denoise: true,
                smooth_cascade_blend: true,
            },
            ShadowQuality::Ultra => Self {
                map_size: 4096,
                shadow_distance: 320.0,
                mask_cascades: 3,
                pcss_enabled: true,
                blocker_taps: 16,
                pcf_taps: 16,
                refresh_periods: [1, 1, 2, 4],
                cascade_margins: [1.0, 1.10, 1.15, 1.20],
                min_caster_texels: 0.0,
                contact_shadows: true,
                contact_steps: 16,
                contact_length: 0.35,
                denoise: true,
                smooth_cascade_blend: true,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_tiers_are_monotonic() {
        let tiers = [
            ShadowQualityPreset::for_tier(ShadowQuality::Low),
            ShadowQualityPreset::for_tier(ShadowQuality::Medium),
            ShadowQualityPreset::for_tier(ShadowQuality::High),
            ShadowQualityPreset::for_tier(ShadowQuality::Ultra),
        ];
        for w in tiers.windows(2) {
            assert!(w[0].map_size <= w[1].map_size);
            assert!(w[0].shadow_distance < w[1].shadow_distance);
            assert!(w[0].mask_cascades <= w[1].mask_cascades);
            assert!(w[0].pcf_taps <= w[1].pcf_taps);
            assert!(w[0].min_caster_texels >= w[1].min_caster_texels);
        }
    }
}
