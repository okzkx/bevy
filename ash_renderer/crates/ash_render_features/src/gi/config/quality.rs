//! SCGI 四档画质画像（Low / Medium / High / Ultra / Custom）。

use super::settings::GiSettings;

/// 一档画质画像的核心参数（采样 / 滤波 / 去噪 / 预算 / 体素分辨率 / 多跳与 bounce 申请一并设定）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityPreset {
    pub samples: u32,
    pub warmup: u32,
    pub budget: u32,
    pub short_hysteresis: f32,
    pub lookup_samples: u32,
    pub denoise_passes: u32,
    pub spatial_radius: f32,
    pub defrag_waves: u32,
    pub rotation_stride: u32,
    pub res: u32,
    pub multi_bounce: bool,
    pub spatial_filter: bool,
    pub bounce_alloc: bool,
    pub mask_alpha_test: bool,
}

/// 画质档位：选档一次性写齐全部画质画像项；任何一项被单独改过就转 [`GiQuality::Custom`]
/// （[`GiQuality::of`] 反查，避免档位名与实际参数脱节）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GiQuality {
    Low,
    #[default]
    Medium,
    High,
    Ultra,
    /// 手改过任一档位字段（单项 `gi_set` 或面板滑杆）。
    Custom,
}

impl GiQuality {
    /// 档位画像；`Custom` 没有画像（保留现值）。
    #[must_use]
    pub fn preset(self) -> Option<QualityPreset> {
        let low = QualityPreset {
            samples: 1,
            warmup: 2,
            budget: 131_072,
            short_hysteresis: 0.90,
            lookup_samples: 2,
            denoise_passes: 1,
            spatial_radius: 1.0,
            defrag_waves: 2,
            rotation_stride: 4,
            res: 32,
            multi_bounce: false,
            spatial_filter: false,
            bounce_alloc: false,
            mask_alpha_test: false,
        };
        let medium = QualityPreset {
            samples: 2,
            warmup: 4,
            budget: 262_144,
            short_hysteresis: 0.85,
            lookup_samples: 4,
            denoise_passes: 2,
            spatial_radius: 1.25,
            defrag_waves: 2,
            rotation_stride: 1,
            res: 32,
            multi_bounce: true,
            spatial_filter: true,
            bounce_alloc: true,
            mask_alpha_test: true,
        };
        let high = QualityPreset {
            samples: 4,
            warmup: 4,
            budget: 524_288,
            short_hysteresis: 0.75,
            lookup_samples: 8,
            denoise_passes: 3,
            spatial_radius: 1.5,
            defrag_waves: 4,
            rotation_stride: 1,
            res: 48,
            multi_bounce: true,
            spatial_filter: true,
            bounce_alloc: true,
            mask_alpha_test: true,
        };
        let ultra = QualityPreset {
            samples: 8,
            warmup: 4,
            budget: 1_048_576,
            short_hysteresis: 0.65,
            lookup_samples: 16,
            denoise_passes: 3,
            spatial_radius: 1.5,
            defrag_waves: 8,
            rotation_stride: 1,
            res: 64,
            multi_bounce: true,
            spatial_filter: true,
            bounce_alloc: true,
            mask_alpha_test: true,
        };
        match self {
            Self::Low => Some(low),
            Self::Medium => Some(medium),
            Self::High => Some(high),
            Self::Ultra => Some(ultra),
            Self::Custom => None,
        }
    }

    /// 把档位写进设置（`Custom` 不动设置）。
    pub fn apply(self, settings: &mut GiSettings) {
        let Some(p) = self.preset() else {
            settings.quality = Self::Custom;
            return;
        };
        settings.samples = p.samples;
        settings.warmup = p.warmup;
        settings.budget = p.budget;
        settings.short_hysteresis = p.short_hysteresis;
        settings.lookup_samples = p.lookup_samples;
        settings.denoise_passes = p.denoise_passes;
        settings.spatial_radius = p.spatial_radius;
        settings.defrag_waves = p.defrag_waves;
        settings.rotation_stride = p.rotation_stride;
        if settings.config.res != p.res {
            let target_size = settings.config.size();
            settings.config = super::volume::SurfaceCacheConfig::from_size(
                target_size,
                p.res,
                settings.config.cascades,
                settings.config.capacity,
            );
        }
        settings.multi_bounce = p.multi_bounce;
        settings.spatial_filter = p.spatial_filter;
        settings.bounce_alloc = p.bounce_alloc;
        settings.mask_alpha_test = p.mask_alpha_test;
        settings.quality = self;
    }

    /// 反查：全部画像项与哪一档完全一致就是哪一档，否则 `Custom`。
    #[must_use]
    pub fn of(settings: &GiSettings) -> Self {
        let fields = |p: QualityPreset| {
            p.samples == settings.samples
                && p.warmup == settings.warmup
                && p.budget == settings.budget
                && (p.short_hysteresis - settings.short_hysteresis).abs() < 1e-6
                && p.lookup_samples == settings.lookup_samples
                && p.denoise_passes == settings.denoise_passes
                && (p.spatial_radius - settings.spatial_radius).abs() < 1e-6
                && p.defrag_waves == settings.defrag_waves
                && p.rotation_stride == settings.rotation_stride
                && p.res == settings.config.res
                && p.multi_bounce == settings.multi_bounce
                && p.spatial_filter == settings.spatial_filter
                && p.bounce_alloc == settings.bounce_alloc
                && p.mask_alpha_test == settings.mask_alpha_test
        };
        for q in [Self::Low, Self::Medium, Self::High, Self::Ultra] {
            if q.preset().is_some_and(fields) {
                return q;
            }
        }
        Self::Custom
    }

    /// BRP/面板用的稳定名称（小写）。
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
            Self::Custom => "custom",
        }
    }

    /// 面板显示名。
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "低（Low）",
            Self::Medium => "中（Medium · 默认）",
            Self::High => "高（High）",
            Self::Ultra => "极高（Ultra）",
            Self::Custom => "自定义（Custom）",
        }
    }

    /// 名称解析（BRP `quality` 参数；大小写不敏感）。
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "ultra" => Some(Self::Ultra),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_match_medium_preset() {
        let s = GiSettings::default();
        assert_eq!(GiQuality::of(&s), GiQuality::Medium);
    }

    #[test]
    fn apply_and_lookup_roundtrip_all_tiers() {
        for q in [
            GiQuality::Low,
            GiQuality::Medium,
            GiQuality::High,
            GiQuality::Ultra,
        ] {
            let mut s = GiSettings::default();
            q.apply(&mut s);
            assert_eq!(s.quality, q);
            assert_eq!(GiQuality::of(&s), q);
        }
        let mut s = GiSettings::default();
        s.budget += 1024;
        assert_eq!(GiQuality::of(&s), GiQuality::Custom);
    }
}
