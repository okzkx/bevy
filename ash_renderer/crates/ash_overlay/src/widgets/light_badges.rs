//! 场景光源 2D 矢量小图标（egui `Order::Background` 无交互画笔）：
//! - 在距离合适处为方向光（太阳）、点光源（灯泡）、聚光灯（光锥）与主要自发光面光源（灯板）
//!   叠画清晰易辨的小徽标；
//! - 画在 Background 层，不拦截场景点击也不破坏稳态按需求值；
//! - 内置远距柔和淡出、屏幕空间防拥挤排重与上限裁剪，并输出投影命中区供场景点选复用。

use std::f32::consts::TAU;

use bevy::math::{ops, Mat4, Quat, Vec2, Vec3};

use ash_render_core::{LightBadgeHitTarget, LightGizmoKind, LightGizmoMarker};
use ash_render_base::debug_draw_port::project_world_to_logical;

/// 单帧最多绘制的 2D 光源徽标数（避免极密集场景图标堆成一团）。
const MAX_DRAWN_BADGES: usize = 48;
/// 两个自发光徽标之间的最小屏幕间距（points）。
const EMISSIVE_MIN_SPACING_PT: f32 = 22.0;
/// 两个解析光源徽标之间的最小屏幕间距（points）。
const ANALYTIC_MIN_SPACING_PT: f32 = 8.0;

/// 徽标层视觉签名：仅在标记清单代数、相机位姿、投影缩放、视口尺寸或全显开关变化时触发重绘，
/// 保证稳态静止帧零额外重绘。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LightBadgesVisualKey {
    generation: u64,
    cam_pos_mm: [i32; 3],
    cam_rot_q: [i32; 4],
    proj_sig: [u32; 4],
    size_px: [u32; 3],
    show_all_badges: bool,
}

impl LightBadgesVisualKey {
    #[must_use]
    pub(crate) fn new(
        generation: u64,
        cam_pos: Vec3,
        cam_rot: Quat,
        clip_from_view: Mat4,
        size: [f32; 3],
        show_all_badges: bool,
    ) -> Self {
        let q = |v: f32, scale: f32| -> i32 {
            if v.is_finite() {
                (v * scale).round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
            } else {
                0
            }
        };
        // 符号归一四元数（q 与 -q 代表同一旋转）。
        let r = if cam_rot.w < 0.0 { -cam_rot } else { cam_rot };
        Self {
            generation,
            cam_pos_mm: [
                q(cam_pos.x, 1000.0),
                q(cam_pos.y, 1000.0),
                q(cam_pos.z, 1000.0),
            ],
            cam_rot_q: [
                q(r.x, 10000.0),
                q(r.y, 10000.0),
                q(r.z, 10000.0),
                q(r.w, 10000.0),
            ],
            proj_sig: [
                clip_from_view.x_axis.x.to_bits(),
                clip_from_view.y_axis.y.to_bits(),
                clip_from_view.z_axis.z.to_bits(),
                clip_from_view.w_axis.z.to_bits(),
            ],
            size_px: [size[0].to_bits(), size[1].to_bits(), size[2].to_bits()],
            show_all_badges,
        }
    }
}

/// 光源 2D 徽标绘制组件（在 `run_egui_pass` 内执行）。
pub(crate) struct LightBadges<'a> {
    pub(crate) ctx: &'a egui::Context,
    pub(crate) markers: &'a [LightGizmoMarker],
    /// 为 true 时仅绘制选中高亮的光源徽标，屏蔽其余未选中条目。
    pub(crate) only_highlighted: bool,
    pub(crate) cam_pos: Vec3,
    pub(crate) view_proj: Mat4,
    pub(crate) screen_points: Vec2,
}

#[derive(Clone, Copy)]
struct ProjectedBadge {
    marker: LightGizmoMarker,
    screen_pos: Vec2,
    distance_m: f32,
    alpha: f32,
    radius_pt: f32,
}

impl LightBadges<'_> {
    /// 投影、筛选、绘制全部可见光源徽标，并把最终可见的屏幕命中区写回 `out_hits`。
    pub(crate) fn show(self, out_hits: &mut Vec<LightBadgeHitTarget>) {
        out_hits.clear();
        if self.markers.is_empty() {
            return;
        }
        let mut candidates: Vec<ProjectedBadge> = Vec::with_capacity(self.markers.len().min(64));
        for &marker in self.markers {
            if self.only_highlighted && !marker.highlighted {
                continue;
            }
            let Some(screen_pos) =
                project_world_to_logical(marker.world_pos, self.view_proj, self.screen_points)
            else {
                continue;
            };
            let distance_m = (marker.world_pos - self.cam_pos).length();
            let alpha = distance_fade(
                marker.kind,
                distance_m,
                marker.range_hint,
                marker.highlighted,
            );
            if alpha <= 0.04 {
                continue;
            }
            let radius_pt = badge_radius(marker.kind, marker.highlighted);
            candidates.push(ProjectedBadge {
                marker,
                screen_pos,
                distance_m,
                alpha,
                radius_pt,
            });
        }
        if candidates.is_empty() {
            return;
        }

        // 优先级排序：高亮优先 → 类别（方向/聚光/点光 > 自发光）→ 高功率优先 → 更近优先。
        candidates.sort_by(|a, b| {
            b.marker
                .highlighted
                .cmp(&a.marker.highlighted)
                .then_with(|| {
                    a.marker
                        .kind
                        .priority_rank()
                        .cmp(&b.marker.kind.priority_rank())
                })
                .then_with(|| b.marker.importance.total_cmp(&a.marker.importance))
                .then_with(|| a.distance_m.total_cmp(&b.distance_m))
        });

        let mut accepted: Vec<ProjectedBadge> =
            Vec::with_capacity(candidates.len().min(MAX_DRAWN_BADGES));
        for cand in candidates {
            if accepted.len() >= MAX_DRAWN_BADGES && !cand.marker.highlighted {
                break;
            }
            let min_dist =
                if cand.marker.kind == LightGizmoKind::Emissive && !cand.marker.highlighted {
                    EMISSIVE_MIN_SPACING_PT
                } else {
                    ANALYTIC_MIN_SPACING_PT
                };
            let min_dist_sq = min_dist * min_dist;
            let crowded = accepted
                .iter()
                .any(|other| (other.screen_pos - cand.screen_pos).length_squared() < min_dist_sq);
            if crowded {
                continue;
            }
            accepted.push(cand);
        }

        // 先画远的再画近的，避免远处图标盖在近处图标上方。
        let mut draw_order = accepted.clone();
        draw_order.sort_by(|a, b| b.distance_m.total_cmp(&a.distance_m));

        let painter = self.ctx.layer_painter(egui::LayerId::new(
            egui::Order::Background,
            egui::Id::new("light_gizmo_badges"),
        ));
        for item in &draw_order {
            draw_badge(&painter, item);
        }

        // 命中表保留按距离升序，供点选时优先命中离相机更近的光源。
        accepted.sort_by(|a, b| a.distance_m.total_cmp(&b.distance_m));
        for item in accepted {
            out_hits.push(LightBadgeHitTarget {
                kind: item.marker.kind,
                screen_pos_pt: item.screen_pos,
                radius_pt: item.radius_pt + 4.0,
                world_pos: item.marker.world_pos,
                distance_m: item.distance_m,
                entity: item.marker.entity,
                light_slot: item.marker.light_slot,
            });
        }
    }
}

/// 按光源类别与视距计算徽标淡出透明度（远距平滑淡出防拥挤，选中态始终保底可见）。
#[must_use]
pub(crate) fn distance_fade(
    kind: LightGizmoKind,
    distance_m: f32,
    range_hint: f32,
    highlighted: bool,
) -> f32 {
    if highlighted {
        return 1.0;
    }
    if !distance_m.is_finite() {
        return 0.0;
    }
    let (near_fade, far_fade, floor) = match kind {
        LightGizmoKind::Directional => (90.0, 420.0, 0.45),
        LightGizmoKind::Point | LightGizmoKind::Spot => {
            let near = (range_hint * 6.0).clamp(32.0, 140.0);
            (near, near * 2.4, 0.0)
        }
        LightGizmoKind::Emissive => {
            let near = (range_hint * 16.0).clamp(16.0, 85.0);
            (near, near * 2.5, 0.0)
        }
    };
    if distance_m <= near_fade {
        1.0
    } else if distance_m >= far_fade {
        floor
    } else {
        let t = (distance_m - near_fade) / (far_fade - near_fade).max(1e-3);
        let smooth = t * t * (3.0 - 2.0 * t);
        1.0 + (floor - 1.0) * smooth
    }
}

fn badge_radius(kind: LightGizmoKind, highlighted: bool) -> f32 {
    let base = match kind {
        LightGizmoKind::Directional => 12.0,
        LightGizmoKind::Point | LightGizmoKind::Spot => 11.0,
        LightGizmoKind::Emissive => 8.5,
    };
    if highlighted {
        base + 2.5
    } else {
        base
    }
}

fn rgba(rgb: [u8; 3], alpha: f32) -> egui::Color32 {
    let a = alpha.round().clamp(0.0, 255.0) as u8;
    egui::Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a)
}

fn draw_badge(painter: &egui::Painter, item: &ProjectedBadge) {
    let c = egui::pos2(item.screen_pos.x, item.screen_pos.y);
    let r = item.radius_pt;
    let a = item.alpha.clamp(0.0, 1.0);
    let tint = item.marker.color_srgb;
    let border_w = if item.marker.highlighted { 2.0 } else { 1.3 };
    let bg = rgba([14, 17, 24], 175.0 * a);
    let fg = rgba(tint, 245.0 * a);
    let ring = rgba(
        tint,
        if item.marker.highlighted {
            255.0
        } else {
            205.0
        } * a,
    );

    match item.marker.kind {
        LightGizmoKind::Directional => {
            painter.circle_filled(c, r, bg);
            painter.circle_stroke(c, r, egui::Stroke::new(border_w, ring));
            painter.circle_filled(c, r * 0.34, fg);
            for i in 0..8u32 {
                let ang = TAU * (i as f32) / 8.0;
                let (s, cs) = ops::sin_cos(ang);
                let dir = egui::vec2(cs, s);
                painter.line_segment(
                    [c + dir * (r * 0.50), c + dir * (r * 0.78)],
                    egui::Stroke::new(1.3, fg),
                );
            }
        }
        LightGizmoKind::Point => {
            painter.circle_filled(c, r, bg);
            painter.circle_stroke(c, r, egui::Stroke::new(border_w, ring));
            // 灯泡圆头 + 灯座短横
            let bulb = c + egui::vec2(0.0, -r * 0.14);
            painter.circle_filled(bulb, r * 0.36, fg);
            painter.line_segment(
                [
                    c + egui::vec2(-r * 0.24, r * 0.36),
                    c + egui::vec2(r * 0.24, r * 0.36),
                ],
                egui::Stroke::new(1.6, fg),
            );
            painter.line_segment(
                [
                    c + egui::vec2(-r * 0.16, r * 0.56),
                    c + egui::vec2(r * 0.16, r * 0.56),
                ],
                egui::Stroke::new(1.3, fg),
            );
        }
        LightGizmoKind::Spot => {
            painter.circle_filled(c, r, bg);
            painter.circle_stroke(c, r, egui::Stroke::new(border_w, ring));
            // 聚光三角形光锥 + 顶灯点
            let apex = c + egui::vec2(0.0, -r * 0.45);
            let bl = c + egui::vec2(-r * 0.46, r * 0.44);
            let br = c + egui::vec2(r * 0.46, r * 0.44);
            painter.add(egui::Shape::convex_polygon(
                vec![apex, br, bl],
                rgba(tint, 95.0 * a),
                egui::Stroke::new(1.4, fg),
            ));
            painter.circle_filled(apex, r * 0.18, fg);
        }
        LightGizmoKind::Emissive => {
            // 圆角方形灯板标，与解析灯的圆形徽标一眼区分
            let rect = egui::Rect::from_center_size(c, egui::vec2(r * 2.0, r * 1.55));
            painter.rect_filled(rect, 3.0, bg);
            painter.rect_stroke(
                rect,
                3.0,
                egui::Stroke::new(border_w, ring),
                egui::StrokeKind::Inside,
            );
            let inner = rect.shrink2(egui::vec2(3.2, 3.0));
            painter.rect_filled(inner, 1.5, rgba(tint, 215.0 * a));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_fade_drops_smoothly_and_preserves_highlighted() {
        assert_eq!(
            distance_fade(LightGizmoKind::Emissive, 5.0, 1.0, false),
            1.0
        );
        assert!(distance_fade(LightGizmoKind::Emissive, 25.0, 1.0, false) < 1.0);
        assert_eq!(
            distance_fade(LightGizmoKind::Emissive, 200.0, 1.0, false),
            0.0
        );
        assert_eq!(
            distance_fade(LightGizmoKind::Emissive, 500.0, 1.0, true),
            1.0
        );
        assert!(distance_fade(LightGizmoKind::Directional, 500.0, 10.0, false) > 0.3);
    }

    #[test]
    fn visual_key_tracks_quaternion_projection_and_show_all_flag() {
        use bevy::camera::{CameraProjection, PerspectiveProjection};
        let q = Quat::from_rotation_y(0.6);
        let p1 = PerspectiveProjection {
            fov: 1.0,
            aspect_ratio: 16.0 / 9.0,
            near: 0.1,
            far: 1000.0,
            ..Default::default()
        }
        .get_clip_from_view();
        let p2 = PerspectiveProjection {
            fov: 1.3,
            aspect_ratio: 16.0 / 9.0,
            near: 0.1,
            far: 1000.0,
            ..Default::default()
        }
        .get_clip_from_view();
        let k1 = LightBadgesVisualKey::new(3, Vec3::ONE, q, p1, [1280.0, 720.0, 1.0], true);
        let k2 = LightBadgesVisualKey::new(3, Vec3::ONE, -q, p1, [1280.0, 720.0, 1.0], true);
        let k_proj = LightBadgesVisualKey::new(3, Vec3::ONE, q, p2, [1280.0, 720.0, 1.0], true);
        let k_flag = LightBadgesVisualKey::new(3, Vec3::ONE, q, p1, [1280.0, 720.0, 1.0], false);
        assert_eq!(k1, k2);
        assert_ne!(k1, k_proj);
        assert_ne!(k1, k_flag);
    }

    #[test]
    fn only_highlighted_filters_unselected_markers() {
        use bevy::camera::{CameraProjection, PerspectiveProjection};
        use bevy::prelude::Transform;
        let ctx = egui::Context::default();
        let proj = PerspectiveProjection {
            fov: 1.0,
            aspect_ratio: 16.0 / 9.0,
            near: 0.1,
            far: 1000.0,
            ..Default::default()
        }
        .get_clip_from_view();
        let cam_tf = Transform::from_xyz(0.0, 0.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y);
        let view = cam_tf.to_matrix().inverse();
        let markers = [
            LightGizmoMarker {
                kind: LightGizmoKind::Point,
                world_pos: Vec3::new(-1.0, 0.0, 0.0),
                color_srgb: [255, 220, 120],
                entity: None,
                light_slot: Some(0),
                importance: 10.0,
                range_hint: 5.0,
                highlighted: true,
            },
            LightGizmoMarker {
                kind: LightGizmoKind::Emissive,
                world_pos: Vec3::new(1.0, 0.0, 0.0),
                color_srgb: [255, 180, 100],
                entity: None,
                light_slot: None,
                importance: 10.0,
                range_hint: 2.0,
                highlighted: false,
            },
        ];
        let mut hits = Vec::new();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        ctx.begin_pass(raw);
        LightBadges {
            ctx: &ctx,
            markers: &markers,
            only_highlighted: true,
            cam_pos: Vec3::new(0.0, 0.0, 5.0),
            view_proj: proj * view,
            screen_points: Vec2::new(1280.0, 720.0),
        }
        .show(&mut hits);
        let mut out = ctx.end_pass();
        out.textures_delta.clear();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].light_slot, Some(0));
    }
}
