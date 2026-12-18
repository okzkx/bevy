//! 光源 3D Gizmo 配置（默认关闭，免干扰日常画质对比与基线截图）。

use bevy::prelude::Resource;

/// 光源 Gizmo 显示配置（面板与 BRP `light_gizmo_set` 读写同一份资源）。
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct LightGizmoSettings {
    /// 总开关：默认关闭；关闭时零绘制耗时、零动态顶点环显存分配。
    pub enabled: bool,
    /// 显示方向光 3D 平行光束箭头集群。
    pub show_directional: bool,
    /// 显示点光源（中心核 + 可选三正交衰减球环）。
    pub show_point: bool,
    /// 显示聚光灯（中心核 + 轴线 + 可选内外锥角线框）。
    pub show_spot: bool,
    /// 显示自发光面光源聚合线框与徽标。
    pub show_emissive: bool,
    /// 是否绘制点光衰减球环与聚光衰减光锥（关时仅留紧凑中心核与方向箭）。
    pub show_range: bool,
    /// 是否在界面背景层叠加光源 2D 矢量小图标。
    pub show_badges: bool,
    /// 被场景几何遮挡线条的透视不透明度系数（0.0 = 完全遮挡隐藏，1.0 = 全透）。
    pub occluded_alpha: f32,
    /// 自发光面光源相对功率过滤阈值（相对当前场景最强自发光体功率的比例，0..=1）。
    pub emissive_power_threshold_ratio: f32,
    /// 自发光面光源绝对功率下限（>= 0，与相对阈值取较大者）。
    pub emissive_min_power: f32,
}

impl Default for LightGizmoSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_directional: true,
            show_point: true,
            show_spot: true,
            show_emissive: true,
            show_range: true,
            show_badges: true,
            occluded_alpha: 0.28,
            emissive_power_threshold_ratio: 0.05,
            emissive_min_power: 0.0,
        }
    }
}

impl LightGizmoSettings {
    /// 夹取全部浮点参数到合法范围，屏蔽 NaN/Inf。
    pub fn clamp_all(&mut self) {
        self.occluded_alpha = clamp_finite(self.occluded_alpha, 0.0, 1.0, 0.28);
        self.emissive_power_threshold_ratio =
            clamp_finite(self.emissive_power_threshold_ratio, 0.0, 1.0, 0.05);
        self.emissive_min_power = clamp_finite(self.emissive_min_power, 0.0, 1.0e9, 0.0);
    }

    /// 是否有任意一类光源开启显示。
    #[must_use]
    pub fn any_category_enabled(&self) -> bool {
        self.enabled
            && (self.show_directional || self.show_point || self.show_spot || self.show_emissive)
    }
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_disabled_and_clamps_non_finite_values() {
        let mut s = LightGizmoSettings::default();
        assert!(!s.enabled);
        assert!(!s.any_category_enabled());
        s.enabled = true;
        assert!(s.any_category_enabled());

        s.occluded_alpha = f32::NAN;
        s.emissive_power_threshold_ratio = 2.5;
        s.emissive_min_power = -10.0;
        s.clamp_all();
        assert!((s.occluded_alpha - 0.28).abs() < 1e-6);
        assert!((s.emissive_power_threshold_ratio - 1.0).abs() < 1e-6);
        assert_eq!(s.emissive_min_power, 0.0);
    }
}
