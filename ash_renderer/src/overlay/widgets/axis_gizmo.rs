//! 右上角坐标轴指示器：世界三轴在视空间的正交投影，随相机旋转实时转动。纯显示
//! widget——零写路径、零新 GPU 资源，形状走 `EguiFrame` shapes 通道，字母用已有
//! 拉丁字形（零纹理增量）。
//!
//! 11.10 起并列两盘：右侧「相机盘」（世界轴在相机视空间），左侧「光方向盘」（灯
//! 局部轴在相机视空间，+Z = `sun_dir` 指向太阳）。两盘同一投影与排序口径，光方向盘
//! 可在面板里关掉（[`AxisGizmoSettings`]）。

use bevy::prelude::*;

/// 坐标轴指示器的显示开关（内存态，不落盘：只影响 overlay 绘制，不是渲染设置）。
#[derive(Resource, Debug, Clone, Copy)]
pub(in crate::overlay) struct AxisGizmoSettings {
    /// 「显示视角方向指示器」（右侧相机盘）：默认开；关掉后相机盘不画，灯盘留原位。
    pub(in crate::overlay) show_camera: bool,
    /// 「显示光方向指示器」（左侧灯盘）：默认开；关掉后灯盘不画，相机盘照旧。
    pub(in crate::overlay) show_light: bool,
}

impl Default for AxisGizmoSettings {
    fn default() -> Self {
        Self {
            show_camera: true,
            show_light: true,
        }
    }
}

/// 指示器一次构建输入：框架 pass 每帧组好。
pub(in crate::overlay) struct AxisGizmo<'a> {
    pub(in crate::overlay) ctx: &'a egui::Context,
    /// 主相机世界旋转；`None`（相机缺席/主窗未建）时两盘都不画。
    pub(in crate::overlay) cam_rotation: Option<Quat>,
    /// 灯实体姿态（`+Z` = `sun_dir`）；`None` = 无方向光或多于一盏，灯盘不画。
    pub(in crate::overlay) light_rotation: Option<Quat>,
    /// 相机盘显示开关（面板勾选；内存态）。
    pub(in crate::overlay) show_camera: bool,
    /// 灯盘显示开关（面板勾选；内存态）。
    pub(in crate::overlay) show_light: bool,
}

/// 盘半径与到窗边的余量（points 域，视觉参数一次定死）。
const RADIUS: f32 = 34.0;
const MARGIN: f32 = 24.0;
/// 两盘之间的水平间距。
const GAP: f32 = 14.0;

impl AxisGizmo<'_> {
    pub(in crate::overlay) fn show(self) {
        let Self {
            ctx,
            cam_rotation,
            light_rotation,
            show_camera,
            show_light,
        } = self;
        let Some(cam_rot) = cam_rotation else {
            return;
        };
        if !show_camera && (!show_light || light_rotation.is_none()) {
            return;
        }
        let screen = ctx.viewport_rect();
        let cam_center = egui::pos2(
            screen.right() - MARGIN - RADIUS,
            screen.top() + MARGIN + RADIUS,
        );
        // 灯盘留在相机盘左侧固定位，避免切换相机盘时灯盘水平跳动。
        if show_light && let Some(light_rot) = light_rotation {
            let light_center = egui::pos2(cam_center.x - (2.0 * RADIUS + GAP), cam_center.y);
            draw_dial(
                ctx,
                light_center,
                cam_rot.inverse() * light_rot,
                egui::Id::new("light_axis_gizmo"),
                true,
            );
        }
        if show_camera {
            draw_dial(
                ctx,
                cam_center,
                cam_rot.inverse(),
                egui::Id::new("axis_gizmo"),
                false,
            );
        }
    }
}

/// 画一只盘：`view_rot` 把实体的三根局部轴投到视空间，屏幕取 `(d.x, -d.y)`。
///
/// `sun_mark` = 灯盘：在 +Z 端点补一个太阳点，与相机盘的 Z 轴区分（+Z 指向太阳）。
fn draw_dial(
    ctx: &egui::Context,
    center: egui::Pos2,
    view_rot: Quat,
    id: egui::Id,
    sun_mark: bool,
) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, id));
    painter.circle_filled(center, RADIUS, egui::Color32::from_black_alpha(150)); // 半透明底盘
    painter.circle_stroke(
        center,
        RADIUS,
        egui::Stroke::new(1.0, egui::Color32::from_white_alpha(60)),
    );

    // 实体→视空间：相机旋转取逆（灯盘再叠灯自身旋转）；视空间 -Z 朝屏幕里。
    // 背向轴先画，近轴压在上层。
    let mut axes = [
        (Vec3::X, "X", egui::Color32::from_rgb(226, 76, 76)),
        (Vec3::Y, "Y", egui::Color32::from_rgb(101, 202, 82)),
        (Vec3::Z, "Z", egui::Color32::from_rgb(88, 138, 235)),
    ]
    .map(|(a, label, color)| (view_rot * a, label, color));
    axes.sort_by(|a, b| a.0.z.total_cmp(&b.0.z));
    for (d, label, color) in axes {
        // egui y 向下、视空间 y 向上：屏幕投影 (d.x, -d.y)。坑：不做归一化——
        // 前缩短线正是"轴指向观察者"的表达，归一化后小转角下三轴恒满长，
        // 指示器看起来不随相机转。
        let dir = egui::vec2(d.x, -d.y);
        let len = dir.length();
        // 深度 k∈[0,1]：背向 0 → 侧向 0.5 → 朝观察者 1，明暗/线宽随动
        let k = d.z * 0.5 + 0.5;
        let color = darken(color, 0.35 + 0.65 * k); // 最背向也保留 35% 亮度
        if len < 0.05 {
            // 轴正对/正背观察者：投影缩成点，点径代替线宽表达远近
            painter.circle_filled(center, 3.0 + 1.5 * k, color);
            continue;
        }
        let end = center + dir * RADIUS;
        painter.line_segment([center, end], egui::Stroke::new(1.5 + k, color));
        if sun_mark && label == "Z" {
            // +Z = 指向太阳：端点加太阳点（同样按深度明暗，避免贴面时抢线）
            painter.circle_filled(
                end,
                3.0 + 1.5 * k,
                darken(egui::Color32::from_rgb(255, 214, 102), 0.55 + 0.45 * k),
            );
        }
        if len > 0.15 {
            // 投影过短的轴不标字母（贴着圆心堆叠），其余标在端点外 9pt
            painter.text(
                end + dir / len * 9.0,
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(12.0),
                color,
            );
        }
    }
}

/// 颜色按比例压暗（RGB 同乘，alpha 保持不透明）：远近轴用明暗区分而不用
/// 透明度——半透明亮色在 epaint 的预乘口径下边缘会发灰，明暗两口径皆无歧义。
fn darken(c: egui::Color32, k: f32) -> egui::Color32 {
    let ch = |v: u8| (v as f32 * k) as u8;
    egui::Color32::from_rgb(ch(c.r()), ch(c.g()), ch(c.b()))
}
