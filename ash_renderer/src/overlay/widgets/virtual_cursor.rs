//! 远程虚拟鼠标 2D 可视化光标：在 egui 最顶前景层（`Order::Debug` 无交互画笔）叠加绘制
//! 圆润三角形虚拟指针与三键按压状态，不新建 Vulkan 管线、不进入 `layer_id_at`、不拦截任何输入。

use crate::scene::VirtualCursorState;

/// 常规待机态虚拟指针主填充色（高亮度纯白，配合黑边在明暗背景都清晰）。
const FILL_IDLE: [u8; 3] = [248, 252, 255];
/// 常规待机态内部虚拟标识配色（亮青色，一眼区分系统真光标）。
const ACCENT_IDLE: [u8; 3] = [34, 211, 238];
/// 左键按住/点击配色（暖橙金）。
const COLOR_LEFT: [u8; 3] = [255, 159, 28];
/// 右键按住/点击配色（亮天青）。
const COLOR_RIGHT: [u8; 3] = [46, 196, 255];
/// 中键按住/点击配色（亮紫洋红）。
const COLOR_MIDDLE: [u8; 3] = [217, 102, 255];
/// 外描边颜色（深炭黑，保证在白色天空或亮界面上锐利可见）。
const OUTLINE_DARK: [u8; 3] = [12, 14, 20];

/// 圆润三角每个顶角的贝塞尔圆弧分段数（3×6 = 18 顶点，曲线丝滑且顶点数极轻）。
const CORNER_SEGMENTS: usize = 6;

/// 2D 虚拟光标绘制组件：由 `run_egui_pass` 在同一 egui pass 末尾组装。
pub(in crate::overlay) struct VirtualCursor<'a> {
    pub(in crate::overlay) ctx: &'a egui::Context,
    pub(in crate::overlay) state: &'a VirtualCursorState,
    pub(in crate::overlay) scale: f32,
}

impl VirtualCursor<'_> {
    pub(in crate::overlay) fn show(self) {
        if !self.state.visible {
            return;
        }
        let Some(pos) = self.state.logical_pos else {
            return;
        };
        let alpha = self.state.alpha.clamp(0.0, 1.0);
        if alpha <= 0.0 {
            return;
        }
        let s = self.scale.clamp(0.5, 2.5);
        let tip = egui::pos2(pos.x, pos.y);
        // 用 Order::Debug 裸画笔：压在所有工具窗口/Tooltip/坐标轴指示器上方，且不注册 Area，
        // 绝不进入 `ctx.layer_id_at`，零干扰点击命中与 `PointerCapture` 仲裁。
        let painter = self.ctx.layer_painter(egui::LayerId::new(
            egui::Order::Debug,
            egui::Id::new("virtual_cursor"),
        ));

        let held = self.state.held;
        let active_rgb = primary_button_rgb(held);
        let fill_rgb = active_rgb.unwrap_or(FILL_IDLE);

        // 1. 点击瞬间扩散波纹（仅在短脉冲期内出现，0.25s 衰减归零）
        if self.state.click_pulse > 0.0 {
            let pulse = self.state.click_pulse.clamp(0.0, 1.0);
            let progress = 1.0 - pulse;
            let pulse_rgb = self
                .state
                .last_click_button
                .map_or(COLOR_LEFT, button_slot_rgb);
            let radius = (5.5 + 15.0 * progress) * s;
            painter.circle_stroke(
                tip,
                radius,
                egui::Stroke::new((2.2 * s).max(1.2), rgba(pulse_rgb, 220.0 * pulse * alpha)),
            );
        }

        // 2. 热点精准准星环（待机态轻巧青环标出落点，按住态高亮彩色光环）
        if let Some(rgb) = active_rgb {
            painter.circle_filled(tip, 6.2 * s, rgba(rgb, 56.0 * alpha));
            painter.circle_stroke(
                tip,
                6.2 * s,
                egui::Stroke::new((1.8 * s).max(1.0), rgba(rgb, 235.0 * alpha)),
            );
        } else {
            painter.circle_stroke(
                tip,
                3.8 * s,
                egui::Stroke::new((1.2 * s).max(1.0), rgba(ACCENT_IDLE, 175.0 * alpha)),
            );
        }

        // 3. 圆润三角形主体（严格凸多边形，顶角圆弧顶点精确落在 tip，零内部接缝）
        let outer_pts = rounded_cursor_triangle(tip, s);
        let shadow_shift = egui::vec2(1.4 * s, 1.9 * s);
        let shadow_pts: Vec<egui::Pos2> = outer_pts.iter().map(|&p| p + shadow_shift).collect();
        painter.add(egui::Shape::convex_polygon(
            shadow_pts,
            rgba([0, 0, 0], 115.0 * alpha),
            egui::Stroke::NONE,
        ));

        painter.add(egui::Shape::convex_polygon(
            outer_pts,
            rgba(fill_rgb, 255.0 * alpha),
            egui::Stroke::new((1.9 * s).max(1.2), rgba(OUTLINE_DARK, 255.0 * alpha)),
        ));

        // 待机态叠加同心小圆润青色内三角，保持清爽圆润并一眼区分系统真光标
        if active_rgb.is_none() {
            let inner_pts = inner_accent_triangle(tip, s);
            painter.add(egui::Shape::convex_polygon(
                inner_pts,
                rgba(ACCENT_IDLE, 220.0 * alpha),
                egui::Stroke::NONE,
            ));
        }

        // 4. 按键按住徽章：仅在有按键按住时显示，多键同按拼成 L+R 等
        if let Some(label) = held_button_label(held) {
            let accent = active_rgb.unwrap_or(COLOR_LEFT);
            draw_button_badge(self.ctx, &painter, tip, s, label, accent, alpha);
        }
    }
}

/// 生成经典斜向圆润三角形鼠标轮廓：
/// 顶角圆弧的中点数学精确贴合 `tip`，左下角与右侧角采用大圆角，整体严格为凸多边形。
fn rounded_cursor_triangle(tip: egui::Pos2, s: f32) -> Vec<egui::Pos2> {
    // 经典现代圆润鼠标骨架（顶角约 46°，左翼略立、右翼自然舒展）
    let rel_v1 = egui::vec2(4.0 * s, 19.6 * s);
    let rel_v2 = egui::vec2(18.0 * s, 11.4 * s);
    let u1 = rel_v1.normalized();
    let u2 = rel_v2.normalized();
    let r_tip = 2.6 * s; // 顶角柔和小圆角：既圆润又清晰指向落点
    let r_base = 4.6 * s; // 底边两角饱满大圆角

    // 令顶角二次贝塞尔曲线在 t=0.5 处的弧顶精确落于 tip
    let v0 = tip - (u1 + u2) * (0.25 * r_tip);
    let v1 = v0 + rel_v1;
    let v2 = v0 + rel_v2;
    rounded_triangle_points([v0, v1, v2], [r_tip, r_base, r_base])
}

/// 生成待机态内部的同心小圆润青色三角（向重心收缩，视觉呼应外轮廓）。
fn inner_accent_triangle(tip: egui::Pos2, s: f32) -> Vec<egui::Pos2> {
    let rel_v1 = egui::vec2(4.0 * s, 19.6 * s);
    let rel_v2 = egui::vec2(18.0 * s, 11.4 * s);
    let u1 = rel_v1.normalized();
    let u2 = rel_v2.normalized();
    let v0 = tip - (u1 + u2) * (0.25 * 2.6 * s);
    let v1 = v0 + rel_v1;
    let v2 = v0 + rel_v2;
    let center = egui::pos2(
        (v0.x + v1.x + v2.x) / 3.0,
        (v0.y + v1.y + v2.y) / 3.0,
    );
    let shrink = |p: egui::Pos2| center + (p - center) * 0.48;
    rounded_triangle_points(
        [shrink(v0), shrink(v1), shrink(v2)],
        [1.4 * s, 2.2 * s, 2.2 * s],
    )
}

/// 对任意三角形三个顶点分别按退距 `radii` 做二次贝塞尔圆角采样，产出顺/逆时针严格凸多边形点列。
fn rounded_triangle_points(verts: [egui::Pos2; 3], radii: [f32; 3]) -> Vec<egui::Pos2> {
    let mut pts = Vec::with_capacity(3 * (CORNER_SEGMENTS + 1));
    for i in 0..3 {
        let prev = verts[(i + 2) % 3];
        let curr = verts[i];
        let next = verts[(i + 1) % 3];
        let dir_in = (prev - curr).normalized();
        let dir_out = (next - curr).normalized();
        let len_in = (prev - curr).length();
        let len_out = (next - curr).length();
        let r = radii[i].min(len_in * 0.45).min(len_out * 0.45);
        let a = curr + dir_in * r;
        let b = curr + dir_out * r;
        for seg in 0..=CORNER_SEGMENTS {
            let t = seg as f32 / CORNER_SEGMENTS as f32;
            let inv = 1.0 - t;
            let p = egui::pos2(
                inv * inv * a.x + 2.0 * inv * t * curr.x + t * t * b.x,
                inv * inv * a.y + 2.0 * inv * t * curr.y + t * t * b.y,
            );
            pts.push(p);
        }
    }
    pts
}

/// 在光标右下方绘制紧凑圆角按键徽章；若贴近窗口边缘则自动翻向内侧防裁切。
fn draw_button_badge(
    ctx: &egui::Context,
    painter: &egui::Painter,
    tip: egui::Pos2,
    s: f32,
    label: &str,
    accent_rgb: [u8; 3],
    alpha: f32,
) {
    let font = egui::FontId::monospace((11.0 * s).clamp(9.0, 24.0));
    let galley = painter.layout_no_wrap(
        label.to_owned(),
        font,
        rgba([255, 255, 255], 255.0 * alpha),
    );
    let pad = egui::vec2(5.5 * s, 2.5 * s);
    let size = galley.size() + pad * 2.0;

    let screen = ctx.viewport_rect();
    let mut min = egui::pos2(tip.x + 15.0 * s, tip.y + 16.0 * s);
    if min.x + size.x > screen.right() - 4.0 {
        min.x = (tip.x - size.x - 6.0 * s).max(screen.left() + 4.0);
    }
    if min.y + size.y > screen.bottom() - 4.0 {
        min.y = (tip.y - size.y - 6.0 * s).max(screen.top() + 4.0);
    }
    let rect = egui::Rect::from_min_size(min, size);
    let rounding = (6.0 * s).clamp(3.0, 12.0);
    painter.rect(
        rect,
        rounding,
        rgba(OUTLINE_DARK, 215.0 * alpha),
        egui::Stroke::new((1.4 * s).max(1.0), rgba(accent_rgb, 245.0 * alpha)),
        egui::StrokeKind::Outside,
    );
    painter.galley(rect.min + pad, galley, egui::Color32::WHITE);
}

fn button_slot_rgb(slot: u8) -> [u8; 3] {
    match slot {
        0 => COLOR_LEFT,
        1 => COLOR_RIGHT,
        _ => COLOR_MIDDLE,
    }
}

fn primary_button_rgb(held: [bool; 3]) -> Option<[u8; 3]> {
    if held[0] {
        Some(COLOR_LEFT)
    } else if held[1] {
        Some(COLOR_RIGHT)
    } else if held[2] {
        Some(COLOR_MIDDLE)
    } else {
        None
    }
}

fn held_button_label(held: [bool; 3]) -> Option<&'static str> {
    match held {
        [false, false, false] => None,
        [true, false, false] => Some("L"),
        [false, true, false] => Some("R"),
        [false, false, true] => Some("M"),
        [true, true, false] => Some("L+R"),
        [true, false, true] => Some("L+M"),
        [false, true, true] => Some("R+M"),
        [true, true, true] => Some("L+R+M"),
    }
}

fn rgba(rgb: [u8; 3], a: f32) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(
        rgb[0],
        rgb[1],
        rgb[2],
        a.clamp(0.0, 255.0).round() as u8,
    )
}

#[cfg(test)]
mod tests {
    use bevy::math::Vec2;

    use super::*;

    fn run_cursor_pass(ctx: &egui::Context, state: &VirtualCursorState, scale: f32) -> usize {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        ctx.begin_pass(raw);
        VirtualCursor { ctx, state, scale }.show();
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        output.shapes.len()
    }

    #[test]
    fn rounded_triangle_apex_aligns_with_tip_and_stays_convex() {
        let tip = egui::pos2(320.0, 240.0);
        let pts = rounded_cursor_triangle(tip, 1.25);
        assert_eq!(pts.len(), 3 * (CORNER_SEGMENTS + 1));

        // 顶角贝塞尔弧中点应精确贴合落点 tip
        let apex = pts[CORNER_SEGMENTS / 2];
        assert!(
            (apex - tip).length() < 1e-4,
            "圆润三角尖端弧顶应精确对准落点，实际偏差 {:?}",
            apex - tip
        );

        // 检查轮廓严格同向凸多边形（所有连续边叉积符号一致）
        let mut sign = 0.0_f32;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            let c = pts[(i + 2) % pts.len()];
            let cross = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
            if cross.abs() > 1e-5 {
                if sign == 0.0 {
                    sign = cross.signum();
                } else {
                    assert_eq!(cross.signum(), sign, "圆润三角轮廓必须保持严格凸性");
                }
            }
        }
        assert_ne!(sign, 0.0);
    }

    #[test]
    fn hidden_cursor_emits_zero_shapes() {
        let ctx = egui::Context::default();
        let state = VirtualCursorState::default();
        assert_eq!(run_cursor_pass(&ctx, &state, 1.0), 0);
    }

    #[test]
    fn visible_cursor_does_not_pollute_layer_hit_test() {
        let ctx = egui::Context::default();
        let state = VirtualCursorState {
            visible: true,
            in_bounds: true,
            alpha: 1.0,
            logical_pos: Some(Vec2::new(400.0, 300.0)),
            held: [true, false, false],
            click_pulse: 0.8,
            last_click_button: Some(0),
            ..Default::default()
        };
        let shape_count = run_cursor_pass(&ctx, &state, 1.0);
        assert!(shape_count > 0, "可见虚拟光标应产出绘制形状");
        // egui 默认会注册全屏 Background 层，裸 Debug 画笔不得注册 Area 覆盖其上
        assert!(
            ctx.layer_id_at(egui::pos2(400.0, 300.0))
                .is_none_or(|layer| layer.order == egui::Order::Background),
            "空白场景处虚拟光标不得污染 layer_id_at 触发 pointer_over_ui"
        );

        // 在同一坐标叠加真实窗口（跑 2 帧使 egui Window 首帧布局落地），hit-test 应命中窗口而非虚拟光标
        for _ in 0..2 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..Default::default()
            };
            ctx.begin_pass(raw);
            egui::Window::new("test_win")
                .fixed_pos(egui::pos2(360.0, 260.0))
                .fixed_size(egui::vec2(120.0, 100.0))
                .show(&ctx, |ui| {
                    ui.label("ok");
                });
            VirtualCursor {
                ctx: &ctx,
                state: &state,
                scale: 1.0,
            }
            .show();
            let mut out = ctx.end_pass();
            out.textures_delta.clear();
        }
        assert_eq!(
            ctx.layer_id_at(egui::pos2(400.0, 300.0)).map(|l| l.order),
            Some(egui::Order::Middle),
            "窗口上方绘制虚拟光标时，hit-test 应仍命中下方窗口"
        );
    }

    #[test]
    fn held_buttons_produce_expected_labels_and_extra_badge_shapes() {
        assert_eq!(held_button_label([false, false, false]), None);
        assert_eq!(held_button_label([true, false, false]), Some("L"));
        assert_eq!(held_button_label([false, true, false]), Some("R"));
        assert_eq!(held_button_label([false, false, true]), Some("M"));
        assert_eq!(held_button_label([true, true, true]), Some("L+R+M"));

        let ctx = egui::Context::default();
        let idle = VirtualCursorState {
            visible: true,
            in_bounds: true,
            alpha: 1.0,
            logical_pos: Some(Vec2::new(1275.0, 715.0)),
            ..Default::default()
        };
        let pressed = VirtualCursorState {
            held: [true, true, false],
            ..idle
        };
        let idle_shapes = run_cursor_pass(&ctx, &idle, 1.0);
        let pressed_shapes = run_cursor_pass(&ctx, &pressed, 1.0);
        assert!(pressed_shapes > idle_shapes, "按键态应叠加高亮与按键徽章形状");
    }
}
