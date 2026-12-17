//! 远程虚拟鼠标 2D 可视化光标：在 egui 最顶前景层（`Order::Debug` 无交互画笔）叠加绘制
//! 虚拟指针与三键按压状态，不新建 Vulkan 管线、不进入 `layer_id_at`、不拦截任何输入。

use crate::scene::VirtualCursorState;

/// 常规待机态虚拟指针主填充色（高亮度纯白，配合黑边在明暗背景都清晰）。
const FILL_IDLE: [u8; 3] = [248, 252, 255];
/// 常规待机态内部虚拟标识条配色（亮青色，一眼区分系统真光标）。
const ACCENT_IDLE: [u8; 3] = [34, 211, 238];
/// 左键按住/点击配色（暖橙金）。
const COLOR_LEFT: [u8; 3] = [255, 159, 28];
/// 右键按住/点击配色（亮天青）。
const COLOR_RIGHT: [u8; 3] = [46, 196, 255];
/// 中键按住/点击配色（亮紫洋红）。
const COLOR_MIDDLE: [u8; 3] = [217, 102, 255];
/// 箭头外描边颜色（深炭黑，保证在白色天空或亮界面上锐利可见）。
const OUTLINE_DARK: [u8; 3] = [12, 14, 20];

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

        // 2. 热点精准准星环（待机态轻巧青环标出落点，按住态高亮彩色双环）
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
                4.0 * s,
                egui::Stroke::new((1.2 * s).max(1.0), rgba(ACCENT_IDLE, 175.0 * alpha)),
            );
        }

        // 3. 指针主体：拆成左翼、右翼、尾柄三块严格凸多边形，规避凹多边形三角剖分失真
        let offset = |dx: f32, dy: f32| egui::pos2(tip.x + dx * s, tip.y + dy * s);
        let p0 = offset(0.0, 0.0); // 最尖端热点，精确对准落点
        let p1 = offset(0.0, 21.0);
        let p2 = offset(5.4, 16.0);
        let p3 = offset(14.8, 14.2);
        let q_right = offset(8.4, 15.425);
        let tail_l = offset(9.0, 23.6);
        let tail_r = offset(12.0, 23.025);

        let shadow_shift = egui::vec2(1.4 * s, 1.8 * s);
        let shadow_color = rgba([0, 0, 0], 115.0 * alpha);
        draw_arrow_body(
            &painter,
            [p0, p1, p2, p3, q_right, tail_l, tail_r].map(|pt| pt + shadow_shift),
            shadow_color,
        );

        let fill_color = rgba(fill_rgb, 255.0 * alpha);
        draw_arrow_body(
            &painter,
            [p0, p1, p2, p3, q_right, tail_l, tail_r],
            fill_color,
        );

        // 待机态叠加亮青色内部识别三角，清晰区分虚拟鼠标与系统光标
        if active_rgb.is_none() {
            let badge_tri = vec![offset(1.8, 5.2), offset(1.8, 15.2), offset(8.8, 12.8)];
            painter.add(egui::Shape::convex_polygon(
                badge_tri,
                rgba(ACCENT_IDLE, 215.0 * alpha),
                egui::Stroke::NONE,
            ));
        }

        // 统一深炭黑外轮廓描边
        let outline = vec![p0, p1, p2, tail_l, tail_r, q_right, p3];
        painter.add(egui::Shape::closed_line(
            outline,
            egui::Stroke::new((1.8 * s).max(1.2), rgba(OUTLINE_DARK, 255.0 * alpha)),
        ));

        // 尖端中心高亮微点，方便截图像素级核对落点
        painter.circle_filled(tip, (1.4 * s).max(1.0), rgba(OUTLINE_DARK, 240.0 * alpha));

        // 4. 按键按住徽章：仅在有按键按住时显示，多键同按拼成 L+R 等
        if let Some(label) = held_button_label(held) {
            let accent = active_rgb.unwrap_or(COLOR_LEFT);
            draw_button_badge(self.ctx, &painter, tip, s, label, accent, alpha);
        }
    }
}

/// 用三块严格凸多边形无接缝拼出经典指针形状：`[p0, p1, p2, p3, q_right, tail_l, tail_r]`。
fn draw_arrow_body(painter: &egui::Painter, pts: [egui::Pos2; 7], fill: egui::Color32) {
    let [p0, p1, p2, p3, q_right, tail_l, tail_r] = pts;
    painter.add(egui::Shape::convex_polygon(
        vec![p0, p1, p2],
        fill,
        egui::Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![p0, p2, p3],
        fill,
        egui::Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![p2, tail_l, tail_r, q_right],
        fill,
        egui::Stroke::NONE,
    ));
}

/// 在光标右下方绘制紧凑按键徽章；若贴近窗口边缘则自动翻向内侧防裁切。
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
    let galley =
        painter.layout_no_wrap(label.to_owned(), font, rgba([255, 255, 255], 255.0 * alpha));
    let pad = egui::vec2(5.0 * s, 2.5 * s);
    let size = galley.size() + pad * 2.0;

    let screen = ctx.viewport_rect();
    let mut min = egui::pos2(tip.x + 15.0 * s, tip.y + 17.0 * s);
    if min.x + size.x > screen.right() - 4.0 {
        min.x = (tip.x - size.x - 6.0 * s).max(screen.left() + 4.0);
    }
    if min.y + size.y > screen.bottom() - 4.0 {
        min.y = (tip.y - size.y - 6.0 * s).max(screen.top() + 4.0);
    }
    let rect = egui::Rect::from_min_size(min, size);
    let rounding = (4.0 * s).clamp(2.0, 8.0);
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
    egui::Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a.clamp(0.0, 255.0).round() as u8)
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
        assert!(
            pressed_shapes > idle_shapes,
            "按键态应叠加高亮与按键徽章形状"
        );
    }
}
