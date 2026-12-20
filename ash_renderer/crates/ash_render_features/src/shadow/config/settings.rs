//! 阴影运行期设置唯一真源：总开关、画质档位、柔和度、接触阴影、缓存调度与调试视图。
//! egui 面板与 BRP 控制面共用 [`SHADOW_PARAM_RANGES`] 范围表，消除默认值与校验漂移。

use bevy::prelude::Resource;

use super::quality::ShadowQualityPreset;

/// 阴影质量预设档位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ShadowQuality {
    Low,
    #[default]
    Medium,
    High,
    Ultra,
}

impl ShadowQuality {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Ultra => "Ultra",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" | "mid" => Some(Self::Medium),
            "high" => Some(Self::High),
            "ultra" => Some(Self::Ultra),
            _ => None,
        }
    }
}

/// 阴影可视化调试模式（0 = 正常关闭）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum ShadowDebugMode {
    #[default]
    Off = 0,
    /// 四级联色块与淡出带叠加视图。
    Cascades = 1,
    /// 全屏 R8 阴影遮罩灰度直出。
    Mask = 2,
    /// 单个级联深度图切片预览。
    MapSlice = 3,
}

impl ShadowDebugMode {
    pub const ALL: [Self; 4] = [Self::Off, Self::Cascades, Self::Mask, Self::MapSlice];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Cascades => "cascades",
            Self::Mask => "mask",
            Self::MapSlice => "map_slice",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Cascades => "级联着色",
            Self::Mask => "纯阴影遮罩",
            Self::MapSlice => "深度图切片",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "cascades" | "shadow_cascades" => Some(Self::Cascades),
            "mask" | "shadow_mask" => Some(Self::Mask),
            "slice" | "map_slice" | "shadow_map_slice" => Some(Self::MapSlice),
            _ => None,
        }
    }
}

/// 方向光阴影后端：CSM v2 为默认主路；RayTraced 为复用 TLAS 的可选实验后端。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ShadowBackend {
    #[default]
    Csm,
    RayTraced,
}

impl ShadowBackend {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Csm => "csm",
            Self::RayTraced => "ray_traced",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "csm" => Some(Self::Csm),
            "rt" | "ray_traced" | "raytraced" => Some(Self::RayTraced),
            _ => None,
        }
    }
}

/// 参数合法范围真源（UI 滑杆与 BRP 校验共享）。
#[derive(Clone, Copy, Debug)]
pub struct ShadowParamRanges {
    pub shadow_distance: (f32, f32),
    pub sun_angular_radius_deg: (f32, f32),
    pub mask_cascades: (u32, u32),
    pub min_caster_texels: (f32, f32),
    pub contact_length: (f32, f32),
    pub contact_thickness: (f32, f32),
    pub debug_slice: (u32, u32),
}

pub const SHADOW_PARAM_RANGES: ShadowParamRanges = ShadowParamRanges {
    shadow_distance: (30.0, 400.0),
    sun_angular_radius_deg: (0.0, 3.0),
    mask_cascades: (1, 3),
    min_caster_texels: (0.0, 4.0),
    contact_length: (0.05, 1.0),
    contact_thickness: (0.01, 0.3),
    debug_slice: (0, 3),
};

/// 方向光阴影运行期设置（egui 与 BRP `shadow_set` 同源写，帧循环只读）。
#[derive(Resource, Clone, Debug)]
pub struct ShadowSettings {
    pub enabled: bool,
    pub quality: ShadowQuality,
    /// 强制每帧全量更新（性能测试开关：绕过静态跳过与远级联缓存分帧）。
    pub force_update: bool,
    /// 固定级联覆盖远距（米）；0 表示按档位默认与场景尺度自动确定。
    pub shadow_distance: f32,
    /// 太阳物理角半径（度），驱动世界尺度物理半影。
    pub sun_angular_radius_deg: f32,
    /// MASK 镂空裁切覆盖级联数（1..=3）。
    pub mask_cascades: u32,
    /// 远级联亚 texel 小投射体剔除阈值（texel，0 表示关闭）。
    pub min_caster_texels: f32,
    /// 启用单面几何硬件背面剔除（双面/MASK 材质维持 NONE）。
    pub backface_culling: bool,
    /// 启用屏幕空间接触阴影。
    pub contact_shadows: bool,
    /// 接触阴影世界步进长度（米）。
    pub contact_length: f32,
    /// 接触阴影深度厚度容差（米）。
    pub contact_thickness: f32,
    /// 启用屏幕阴影空间边缘保持去噪。
    pub denoise: bool,
    /// 启用透明物体接收方向光阴影。
    pub transparent_receive: bool,
    /// 调试可视化模式。
    pub debug_mode: ShadowDebugMode,
    /// `MapSlice` 调试模式预览的级联索引（0..=3）。
    pub debug_slice: u32,
    /// 方向光阴影后端（CSM 主路或可选 RT 真值对照）。
    pub backend: ShadowBackend,
}

impl Default for ShadowSettings {
    fn default() -> Self {
        let mut s = Self {
            enabled: true,
            quality: ShadowQuality::Medium,
            force_update: false,
            shadow_distance: 140.0,
            sun_angular_radius_deg: 0.75,
            mask_cascades: 2,
            min_caster_texels: 1.25,
            backface_culling: true,
            contact_shadows: true,
            contact_length: 0.25,
            contact_thickness: 0.06,
            denoise: false,
            transparent_receive: true,
            debug_mode: ShadowDebugMode::Off,
            debug_slice: 0,
            backend: ShadowBackend::Csm,
        };
        s.apply_quality(ShadowQuality::Medium);
        s
    }
}

impl ShadowSettings {
    /// 按画质档位重写全部质量相关参数，保留总开关、`force_update`、调试视图与后端选择。
    pub fn apply_quality(&mut self, quality: ShadowQuality) {
        let p = ShadowQualityPreset::for_tier(quality);
        self.quality = quality;
        self.shadow_distance = p.shadow_distance;
        self.mask_cascades = p.mask_cascades;
        self.min_caster_texels = p.min_caster_texels;
        self.contact_shadows = p.contact_shadows;
        self.contact_length = p.contact_length;
        self.denoise = p.denoise;
    }

    #[must_use]
    pub fn preset(&self) -> ShadowQualityPreset {
        ShadowQualityPreset::for_tier(self.quality)
    }

    /// 计算影响深度图内容的配置指纹（变化时触发全级联缓存失效；不含调试模式）。
    #[must_use]
    pub fn depth_settings_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.quality as u8).hash(&mut h);
        self.shadow_distance.to_bits().hash(&mut h);
        self.mask_cascades.hash(&mut h);
        self.min_caster_texels.to_bits().hash(&mut h);
        self.backface_culling.hash(&mut h);
        // 切换阴影后端（如 RT 期间跳过 CSM 后切回 CSM）须立即全量重绘深度图，防读陈旧级联。
        (self.backend as u8).hash(&mut h);
        h.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_settings_key_invalidates_on_backend_and_culling_changes() {
        let base = ShadowSettings::default();
        let mut no_bfc = base.clone();
        no_bfc.backface_culling = !base.backface_culling;
        assert_ne!(base.depth_settings_key(), no_bfc.depth_settings_key());

        let mut rt = base.clone();
        rt.backend = ShadowBackend::RayTraced;
        assert_ne!(base.depth_settings_key(), rt.depth_settings_key());

        // 调试可视化模式不影响深度图内容，指纹保持一致
        let mut dbg = base.clone();
        dbg.debug_mode = ShadowDebugMode::Mask;
        assert_eq!(base.depth_settings_key(), dbg.depth_settings_key());
    }
}
