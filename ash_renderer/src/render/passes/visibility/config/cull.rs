//! 视锥剔除配置、诊断账面与 CPU 参照纯函数（同时向 `passes/shadow` 稳定提供
//! [`frustum_planes`] 与 [`aabb_visible`] 契约）。

use bevy::math::{Mat4, Vec3, Vec4};
use bevy::prelude::Resource;

/// 视锥六平面提取（Gribb-Hartmann，列主序 `view_proj`）：每个平面是 world 空间
/// 半空间 `(a,b,c,d)`，**`dot(p, plane) ≥ 0` 为内侧**。顺序 = 左/右/下/上/近/远；
/// 法线不归一化（内外判定只看符号）。
#[must_use]
pub fn frustum_planes(view_proj: &Mat4) -> [Vec4; 6] {
    let (r0, r1, r2, r3) = (
        view_proj.row(0),
        view_proj.row(1),
        view_proj.row(2),
        view_proj.row(3),
    );
    [
        r0 + r3, // x_c + w_c ≥ 0（左）
        r3 - r0, // w_c − x_c ≥ 0（右）
        r1 + r3, // y_c + w_c ≥ 0（下）
        r3 - r1, // w_c − y_c ≥ 0（上）
        r2,      // z_c ≥ 0（近，D3D 型 clip volume）
        r3 - r2, // w_c − z_c ≥ 0（远）
    ]
}

/// AABB 对单平面的整盒排除判定：法线同号侧的 p 顶点落在半空间外 = 全盒在外。
#[must_use]
fn aabb_outside_plane(plane: Vec4, min: Vec3, max: Vec3) -> bool {
    let p = Vec3::new(
        if plane.x >= 0.0 { max.x } else { min.x },
        if plane.y >= 0.0 { max.y } else { min.y },
        if plane.z >= 0.0 { max.z } else { min.z },
    );
    plane.truncate().dot(p) + plane.w < 0.0
}

/// AABB 与视锥的保守可见判定（与 `cull.wgsl` 逐位同语义）。
#[must_use]
pub fn aabb_visible(planes: &[Vec4; 6], min: Vec3, max: Vec3) -> bool {
    !planes.iter().any(|&p| aabb_outside_plane(p, min, max))
}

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
    use bevy::math::{Mat4, Vec3, Vec4};

    use super::{aabb_outside_plane, aabb_visible, frustum_planes};

    /// 恒等 view_proj 的六平面 = NDC 盒半空间（D3D 型 Z[0,1]），钉死行组合约定。
    #[test]
    fn identity_planes_are_ndc_box() {
        let planes = frustum_planes(&Mat4::IDENTITY);
        let close = |a: Vec4, b: [f32; 4]| {
            a.to_array()
                .iter()
                .zip(b)
                .all(|(x, y)| (x - y).abs() < 1e-6)
        };
        assert!(close(planes[0], [1.0, 0.0, 0.0, 1.0]), "左 = row0+row3");
        assert!(close(planes[1], [-1.0, 0.0, 0.0, 1.0]), "右 = row3−row0");
        assert!(close(planes[2], [0.0, 1.0, 0.0, 1.0]), "下 = row1+row3");
        assert!(close(planes[3], [0.0, -1.0, 0.0, 1.0]), "上 = row3−row1");
        assert!(close(planes[4], [0.0, 0.0, 1.0, 0.0]), "近 = row2（Z≥0）");
        assert!(close(planes[5], [0.0, 0.0, -1.0, 1.0]), "远 = row3−row2");
    }

    /// 恒等视锥（= 盒 [-1,1]²×[0,1]）下的可见性判定：内部/跨界/外部三态。
    #[test]
    fn identity_frustum_visibility() {
        let planes = frustum_planes(&Mat4::IDENTITY);
        assert!(aabb_visible(&planes, Vec3::splat(-0.5), Vec3::splat(0.5)));
        assert!(aabb_visible(
            &planes,
            Vec3::new(-1.5, -0.5, 0.5),
            Vec3::new(-0.5, 0.5, 0.5)
        ));
        assert!(!aabb_visible(
            &planes,
            Vec3::new(-3.0, -0.5, 0.5),
            Vec3::new(-2.0, 0.5, 0.5)
        ));
        assert!(!aabb_visible(
            &planes,
            Vec3::new(-0.5, -0.5, -2.0),
            Vec3::new(0.5, 0.5, -0.1)
        ));
        assert!(aabb_visible(
            &planes,
            Vec3::new(-0.5, -0.5, -0.5),
            Vec3::new(0.5, 0.5, 0.5)
        ));
        assert!(!aabb_visible(
            &planes,
            Vec3::new(-0.5, -0.5, 2.0),
            Vec3::new(0.5, 0.5, 3.0)
        ));
    }

    /// 单平面 p 顶点选择的方向性：法线分量符号决定取 max/min 侧。
    #[test]
    fn p_vertex_selection() {
        let plane = Vec4::new(1.0, -1.0, 0.0, 0.0);
        assert!(!aabb_outside_plane(plane, Vec3::ZERO, Vec3::ONE));
        assert!(aabb_outside_plane(
            plane,
            Vec3::new(-4.0, 2.0, 0.0),
            Vec3::new(-2.0, 4.0, 1.0),
        ));
    }

    /// 与 `conservative_world_aabb` 配合：非均匀缩放 + 旋转的世界盒在视锥内/外的判定。
    #[test]
    fn world_aabb_vs_frustum_matches_conservative_box() {
        use crate::render::resident::tables::instance_table::conservative_world_aabb;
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
