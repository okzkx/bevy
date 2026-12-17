//! 光源 Gizmo 世界空间标记清单与 2D 屏幕徽标命中表（纯 CPU 数据，供 `driver` 产出、
//! `overlay` 投影绘制徽标、`14.5` 场景拾取消费，保持六层依赖单向无环）。

use bevy::prelude::{Entity, Resource, Vec2, Vec3};

/// 光源 Gizmo 的四类分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LightGizmoKind {
    Directional,
    Point,
    Spot,
    Emissive,
}

impl LightGizmoKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Directional => "directional",
            Self::Point => "point",
            Self::Spot => "spot",
            Self::Emissive => "emissive",
        }
    }

    /// 徽标排重优先级（数值越小越优先保留：解析光源始终优先于密集自发光灯板）。
    #[must_use]
    pub const fn priority_rank(self) -> u8 {
        match self {
            Self::Directional => 0,
            Self::Spot => 1,
            Self::Point => 2,
            Self::Emissive => 3,
        }
    }
}

/// 一条待在屏幕空间投影绘制 2D 徽标的光源世界标记。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightGizmoMarker {
    pub kind: LightGizmoKind,
    pub world_pos: Vec3,
    pub color_srgb: [u8; 3],
    /// 对应的 Bevy 实体（方向光、ECS 点/聚光、自发光网格为 `Some`；纯 BRP 注入灯为 `None`）。
    pub entity: Option<Entity>,
    /// 对应的常驻局部灯表槽号（仅点光/聚光为 `Some`）。
    pub light_slot: Option<u32>,
    /// 重要度（用于降序排重与上限裁剪；自发光即估算辐射功率）。
    pub importance: f32,
    /// 距离淡出参考尺度（点/聚光取半径、自发光取包围盒对角线、方向光取展示尺度）。
    pub range_hint: f32,
    /// 当前是否高亮（选中态）。
    pub highlighted: bool,
}

/// 驱动层每帧发布的活跃光源世界标记清单（仅内容真变化才推进 `generation`，保 UI 稳态零重绘）。
#[derive(Resource, Default, Debug)]
pub struct LightGizmoMarkerList {
    pub markers: Vec<LightGizmoMarker>,
    pub generation: u64,
}

impl LightGizmoMarkerList {
    /// 仅在清单实际变化时替换并递增代数。
    pub fn update(&mut self, next: Vec<LightGizmoMarker>) {
        if self.markers != next {
            self.markers = next;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// 清空清单（仅原非空时推进代数）。
    pub fn clear(&mut self) {
        if !self.markers.is_empty() {
            self.markers.clear();
            self.generation = self.generation.wrapping_add(1);
        }
    }
}

/// 屏幕空间已绘制的一个光源 2D 徽标命中区（供后续场景点选优先命中无网格光源）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightBadgeHitTarget {
    pub kind: LightGizmoKind,
    /// 屏幕逻辑坐标（points，左上原点，与 egui / Bevy `Window::cursor_position` 同域）。
    pub screen_pos_pt: Vec2,
    /// 命中半径（points）。
    pub radius_pt: f32,
    /// 世界空间位置与离相机直线距离（米），用于与几何射线命中按远近裁决。
    pub world_pos: Vec3,
    pub distance_m: f32,
    pub entity: Option<Entity>,
    pub light_slot: Option<u32>,
}

/// 当前帧屏幕空间全部可见光源徽标的命中表（`overlay` 投影写入，场景拾取只读消费）。
#[derive(Resource, Default, Debug)]
pub struct LightGizmoScreenHits {
    pub targets: Vec<LightBadgeHitTarget>,
}

/// 将世界坐标投影到屏幕逻辑坐标（points，左上原点）。位于相机背面或视口外过多时返回 `None`。
#[must_use]
pub fn project_world_to_logical(
    world_pos: Vec3,
    view_proj: bevy::math::Mat4,
    screen_points: Vec2,
) -> Option<Vec2> {
    if screen_points.x <= 0.0 || screen_points.y <= 0.0 || !world_pos.is_finite() {
        return None;
    }
    let clip = view_proj * world_pos.extend(1.0);
    if !clip.w.is_finite() || clip.w <= 1e-4 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    if !ndc.is_finite() || ndc.x.abs() > 1.08 || ndc.y.abs() > 1.08 {
        return None;
    }
    Some(Vec2::new(
        (ndc.x * 0.5 + 0.5) * screen_points.x,
        (0.5 - ndc.y * 0.5) * screen_points.y,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_list_only_bumps_generation_on_real_change() {
        let mut list = LightGizmoMarkerList::default();
        let m = LightGizmoMarker {
            kind: LightGizmoKind::Point,
            world_pos: Vec3::new(1.0, 2.0, 3.0),
            color_srgb: [255, 200, 100],
            entity: None,
            light_slot: Some(0),
            importance: 10.0,
            range_hint: 5.0,
            highlighted: false,
        };
        list.update(vec![m]);
        assert_eq!(list.generation, 1);
        list.update(vec![m]);
        assert_eq!(list.generation, 1, "相同内容不应递增代数");
        list.clear();
        assert_eq!(list.generation, 2);
        list.clear();
        assert_eq!(list.generation, 2, "重复清零不应递增代数");
    }

    #[test]
    fn project_world_to_logical_maps_center_and_rejects_behind_camera() {
        use bevy::camera::CameraProjection;
        let tf = bevy::prelude::Transform::from_xyz(0.0, 0.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y);
        let proj = bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_4,
            aspect_ratio: 16.0 / 9.0,
            near: 0.1,
            far: 1000.0,
            ..Default::default()
        }
        .get_clip_from_view();
        let vp = proj * tf.to_matrix().inverse();
        let pt = project_world_to_logical(Vec3::ZERO, vp, Vec2::new(1280.0, 720.0))
            .expect("原点正对相机必须投到屏幕中央");
        assert!((pt.x - 640.0).abs() < 0.5);
        assert!((pt.y - 360.0).abs() < 0.5);

        let behind = project_world_to_logical(Vec3::new(0.0, 0.0, 10.0), vp, Vec2::new(1280.0, 720.0));
        assert!(behind.is_none(), "相机背后点不应投影命中");
    }
}
