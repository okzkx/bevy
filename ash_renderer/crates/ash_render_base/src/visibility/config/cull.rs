//! 视锥剔除配置与诊断账面；纯数学函数 [`frustum_planes`] / [`aabb_visible`] 真源收在底座 `render::core::math::frustum`。

use bevy::prelude::Resource;

pub use ash_render_core::core::math::frustum::{aabb_visible, frustum_planes};

/// 剔除开关（egui checkbox 与 BRP `cull_set_enabled` 写，帧备料读）。
/// 关 = 主视图标记全可见：由录制阶段 GPU `cmd_fill_buffer` 填全 1。
#[derive(Resource, Clone, Copy, Debug)]
pub struct CullSettings {
    pub enabled: bool,
}

impl Default for CullSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// 剔除诊断读数（帧备料按需刷新，egui 面板/BRP 读）。只做计量，不得用它决定画什么。
#[derive(Resource, Default, Clone, Copy, Debug)]
pub struct CullDiagnostics {
    /// 本帧剔除开关快照。
    pub enabled: bool,
    /// dispatch 上界（实例槽 bump bound）。
    pub bound: u32,
    /// 可见标记数（在场可绘行中 marks=1 的行数；未采样时等于在场行数上界）。
    pub visible_count: u32,
    /// 参与统计的行数（= 本帧 DrawList 可绘行数）。
    pub rows_compared: usize,
    /// 读数所属帧槽（0..MAX_FRAMES_IN_FLIGHT，陈旧度 ≤2 帧的来源标注）。
    pub marks_frame: usize,
    /// 剔除/LOD 诊断面板本帧是否打开（关闭态跳过每帧 GPU→CPU 回读与 CPU 扫描）。
    pub panel_active: bool,
    /// 本帧 `visible_count` 是否来自实时异步 GPU 回读（BRP `draw_stats` 据此决定是否按需读回）。
    pub live_sampled: bool,
}

#[cfg(test)]
mod tests {
    use bevy::math::{Mat4, Vec3};

    use super::{aabb_visible, frustum_planes};

    /// 与 `conservative_world_aabb` 配合：非均匀缩放 + 旋转的世界盒在视锥内/外的判定。
    #[test]
    fn world_aabb_vs_frustum_matches_conservative_box() {
        use ash_render_core::resident::tables::instance_table::conservative_world_aabb;
        let view = Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0));
        let ortho = Mat4::from_cols_array(&[
            0.5, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 1.0, 1.0,
        ]);
        let planes = frustum_planes(&(ortho * view));
        let model = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_6)
            * Mat4::from_scale(Vec3::new(2.0, 0.5, 3.0));
        let (wmin, wmax) = conservative_world_aabb(&model, [-1.0; 3], [1.0; 3]);
        assert!(aabb_visible(
            &planes,
            Vec3::from_array(wmin),
            Vec3::from_array(wmax),
        ));
        let shift = Vec3::new(20.0, 0.0, 0.0);
        assert!(!aabb_visible(
            &planes,
            Vec3::from_array(wmin) + shift,
            Vec3::from_array(wmax) + shift,
        ));
    }
}
