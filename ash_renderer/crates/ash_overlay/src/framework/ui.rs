//! 极薄视口 HUD 框架：Startup 建 Context + 字体，Update 仅在 4 项视口空间叠加件
//! （坐标盘、光源 2D 徽标、远程虚拟光标、资产加载提示）状态变化时跑一次轻 pass，
//! 产出 [`EguiFrame`] 交给 `draw_frame` 的 [`super::paint::paint_overlay`] 渲染。
//!
//! 本层无交互式面板或文本框，[`PointerCapture`] 恒为空闲态，不抢占 3D 视口键鼠输入。

use std::sync::Arc;

use bevy::{
    camera::{Camera, Projection},
    ecs::system::SystemParam,
    prelude::*,
    window::{PrimaryWindow, Window},
};

use super::paint::AtlasMirror;
use crate::widgets::asset_load_popup::{load_activity_tick, AssetLoadPopup, LoadActivity};
use crate::widgets::axis_gizmo::{AxisGizmo, AxisGizmoSettings};
use crate::widgets::light_badges::{LightBadges, LightBadgesVisualKey};
use crate::widgets::virtual_cursor::VirtualCursor;
use ash_common::error_syntax::{unwrap_or_return, OnceLog};
use ash_render_base::LightGizmoSettings;
use ash_render_core::{EguiPassTiming, LightGizmoMarkerList, LightGizmoScreenHits};
use ash_scene::{
    sun_rotation, PointerCapture, PointerCaptureSet, SunOrbit, VirtualCursorSet,
    VirtualCursorSettings, VirtualCursorState, VirtualCursorVisualKey,
};

use ash_macros::system;

/// 极薄视口 HUD 插件：Startup 建 egui Context，Update 按变化门控绘制 4 项视口叠加件。
pub struct OverlayPlugin;

impl Plugin for OverlayPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, init_egui)
            // 无窗口内交互面板，输入仲裁保持空释放态（相机/日光/点选始终直通 3D 视口）
            .init_resource::<PointerCapture>()
            .add_systems(
                Update,
                publish_pointer_capture
                    .in_set(PointerCaptureSet)
                    .after(run_egui_pass),
            )
            .add_systems(
                Update,
                (load_activity_tick, run_egui_pass.after(VirtualCursorSet)).chain(),
            );
    }
}

/// egui 全局状态：`Context`（Arc 内核，克隆共享同一份）。
#[derive(Resource)]
pub struct EguiState {
    pub ctx: egui::Context,
}

/// 一帧视口 HUD 输出（Update 产，`draw_frame` 内绘制段消费）。
#[derive(Resource)]
pub struct EguiFrame {
    /// 视口 HUD 层（4 项空间叠加件同一 pass 产出，按视觉签名变更门控）。
    pub panel: EguiLayer,
    /// 本帧 pixels_per_point（= 窗口 scale_factor，默认 1.0 防首帧除零）。
    pub pixels_per_point: f32,
    /// 屏幕 points 尺寸（scissor 换算的分母域）。
    pub screen_points: Vec2,
}

impl Default for EguiFrame {
    fn default() -> Self {
        Self {
            panel: EguiLayer::default(),
            pixels_per_point: 1.0,
            screen_points: Vec2::ZERO,
        }
    }
}

/// 一层 egui 产出：跳过帧不重跑 pass，绘制段按 `generation` 命中镶嵌缓存。
#[derive(Default)]
pub struct EguiLayer {
    pub shapes: Vec<egui::epaint::ClippedShape>,
    pub generation: u64,
}

/// 保持输入仲裁处于空闲态；仅在存在非空占位标志时写回，避免每帧触发无效变更。
#[system]
fn publish_pointer_capture(mut capture: ResMut<PointerCapture>) {
    if capture.over_ui || capture.wants_keyboard {
        *capture = PointerCapture::default();
    }
}

/// Startup：建 egui Context + 装字体 + 插极简 HUD 状态资源。
#[system]
fn init_egui(mut commands: Commands) {
    let state = EguiState {
        ctx: egui::Context::default(),
    };
    state.ctx.set_fonts(load_fonts());
    commands.insert_resource(state);
    commands.insert_resource(EguiFrame::default());
    commands.insert_resource(EguiPassTiming::default());
    commands.insert_resource(LoadActivity::default());
    commands.insert_resource(AtlasMirror::default());
    info!("[startup] 视口 HUD 就绪（坐标盘 / 光源徽标 / 虚拟光标 / 加载提示）");
}

/// 默认字体 + 微软雅黑 CJK 回退（供加载提示与光源徽标中文显示）。
fn load_fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    const MSYH: &str = r"C:\Windows\Fonts\msyh.ttc";
    match std::fs::read(MSYH) {
        Ok(bytes) => {
            fonts
                .font_data
                .insert("msyh".into(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(1, "msyh".into());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("msyh".into());
        }
        Err(e) => {
            warn!("读取 {MSYH} 失败（{e}）：视口 HUD 的 CJK 将显示为豆腐块，其余照常");
        }
    }
    fonts
}

/// 视口 HUD 只读参数束（仅驱动视口内小部件渲染，不回写渲染设置）。
#[derive(SystemParam)]
struct ViewportHudParams<'w, 's> {
    time: Res<'w, Time>,
    timing: ResMut<'w, EguiPassTiming>,
    cameras: Query<'w, 's, (&'static GlobalTransform, &'static Projection), With<Camera>>,
    lights: Query<'w, 's, &'static SunOrbit>,
    axis_gizmo: Res<'w, AxisGizmoSettings>,
    light_gizmo_3d: Res<'w, LightGizmoSettings>,
    light_markers: Res<'w, LightGizmoMarkerList>,
    light_screen_hits: ResMut<'w, LightGizmoScreenHits>,
    virtual_cursor_settings: Res<'w, VirtualCursorSettings>,
    virtual_cursor_state: Res<'w, VirtualCursorState>,
    load_activity: Res<'w, LoadActivity>,
}

impl ViewportHudParams<'_, '_> {
    /// 恰好一盏方向光时返回其朝向（`+Z` = 太阳方向），否则返回 `None`。
    fn light_rotation(&self) -> Option<Quat> {
        let mut iter = self.lights.iter();
        let orbit = iter.next()?;
        if iter.next().is_some() {
            return None;
        }
        Some(sun_rotation(orbit))
    }
}

/// pass 变更门控的跨帧 Local 状态。
#[derive(SystemParam)]
struct PassGate<'w, 's> {
    _p: std::marker::PhantomData<&'w ()>,
    first_shapes_logged: Local<'s, OnceLog>,
    pass_ever_ran: Local<'s, bool>,
    last_size: Local<'s, [f32; 3]>,
    last_cam_rot: Local<'s, Option<(Option<Quat>, bool)>>,
    last_light: Local<'s, Option<(Option<Quat>, bool)>>,
    last_virtual_cursor: Local<'s, Option<VirtualCursorVisualKey>>,
    last_light_badges: Local<'s, Option<LightBadgesVisualKey>>,
    last_load_active: Local<'s, bool>,
}

/// Update：仅在 4 项视口空间叠加件的视觉签名发生变化或加载动画播放期间重跑 egui pass；
/// 稳态静止帧直接跳过，由 `paint_overlay` 零开销复用上一帧镶嵌缓存。
#[system]
fn run_egui_pass(
    state: Res<EguiState>,
    mut frame: ResMut<EguiFrame>,
    mut mirror: ResMut<AtlasMirror>,
    mut hud: ViewportHudParams,
    mut gate: PassGate,
    window: Query<&Window, With<PrimaryWindow>>,
) {
    let window = unwrap_or_return!(window.iter().next());
    let pass_clock = std::time::Instant::now();
    let ppp = window.scale_factor();
    let screen_points = Vec2::new(window.width(), window.height());
    // 窗口最小化或 DPI 异常时跳过本帧 pass，避免产生零尺寸退化几何与除零风险。
    if !screen_points.x.is_finite()
        || !screen_points.y.is_finite()
        || screen_points.x <= 0.0
        || screen_points.y <= 0.0
        || !ppp.is_finite()
        || ppp <= 0.0
    {
        hud.timing.record(0.0);
        return;
    }
    let size = [window.width(), window.height(), ppp];
    let size_changed = *gate.last_size != size;

    let cam_view = hud.cameras.iter().next().map(|(tf, proj)| {
        let clip_from_view = proj.get_clip_from_view();
        (
            tf.translation(),
            tf.rotation(),
            clip_from_view,
            clip_from_view * tf.affine().inverse(),
        )
    });
    let cam_rot = cam_view.map(|(_, rot, _, _)| rot);
    let cam_show = hud.axis_gizmo.show_camera;
    let light_rot = hud.light_rotation();
    let light_show = hud.axis_gizmo.show_light;
    let any_gizmo_visible = cam_show || (light_show && light_rot.is_some());

    let cam_show_changed = gate
        .last_cam_rot
        .is_none_or(|(_, last_show)| last_show != cam_show);
    let cam_rot_changed = cam_show_changed
        || (any_gizmo_visible
            && gate
                .last_cam_rot
                .is_none_or(|(last_rot, _)| last_rot != cam_rot));
    let light_changed = *gate.last_light != Some((light_rot, light_show));

    let cursor_cfg = *hud.virtual_cursor_settings;
    let cursor_sig = if cursor_cfg.enabled {
        hud.virtual_cursor_state.visual_signature(cursor_cfg.scale)
    } else {
        None
    };
    let cursor_changed = *gate.last_virtual_cursor != cursor_sig;

    let light_gizmo_cfg = *hud.light_gizmo_3d;
    let show_all_badges = light_gizmo_cfg.enabled && light_gizmo_cfg.show_badges;
    let has_highlighted_marker = hud.light_markers.markers.iter().any(|m| m.highlighted);
    let badges_active =
        !hud.light_markers.markers.is_empty() && (show_all_badges || has_highlighted_marker);
    let light_badges_sig = if badges_active {
        cam_view.map(|(pos, rot, clip_from_view, _)| {
            LightBadgesVisualKey::new(
                hud.light_markers.generation,
                pos,
                rot,
                clip_from_view,
                size,
                show_all_badges,
            )
        })
    } else {
        None
    };
    let light_badges_changed = *gate.last_light_badges != light_badges_sig;
    let load_active = hud.load_activity.active;
    let load_changed = load_active || (*gate.last_load_active != load_active);

    let hud_due = !*gate.pass_ever_ran
        || size_changed
        || load_changed
        || cam_rot_changed
        || light_changed
        || cursor_changed
        || light_badges_changed;

    if hud_due {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(screen_points.x, screen_points.y),
            )),
            time: Some(hud.time.elapsed_secs_f64()),
            ..Default::default()
        };
        state.ctx.set_pixels_per_point(ppp);
        state.ctx.begin_pass(raw);

        // 1. 光源 2D 徽标与屏幕点选命中区（Background 层）
        if badges_active
            && let Some((cam_pos, _, _, view_proj)) = cam_view
        {
            LightBadges {
                ctx: &state.ctx,
                markers: &hud.light_markers.markers,
                only_highlighted: !show_all_badges,
                cam_pos,
                view_proj,
                screen_points,
            }
            .show(&mut hud.light_screen_hits.targets);
        } else {
            hud.light_screen_hits.targets.clear();
        }

        // 2. 右上角相机 + 太阳方向双坐标盘
        AxisGizmo {
            ctx: &state.ctx,
            cam_rotation: cam_rot,
            light_rotation: light_rot,
            show_camera: cam_show,
            show_light: light_show,
        }
        .show();

        // 3. 右下角资产流式加载轻提示
        if load_active {
            AssetLoadPopup {
                ctx: &state.ctx,
                text: &hud.load_activity.status_text,
            }
            .show();
        }

        // 4. 最顶层远程虚拟鼠标 2D 光标
        if cursor_cfg.enabled {
            VirtualCursor {
                ctx: &state.ctx,
                state: &hud.virtual_cursor_state,
                scale: cursor_cfg.scale,
            }
            .show();
        }

        let egui::FullOutput {
            shapes,
            mut textures_delta,
            ..
        } = state.ctx.end_pass();
        mirror.fold(&mut textures_delta);
        frame.panel.shapes = shapes;
        frame.panel.generation += 1;
        *gate.pass_ever_ran = true;
        *gate.last_cam_rot = Some((cam_rot, cam_show));
        *gate.last_light = Some((light_rot, light_show));
        *gate.last_virtual_cursor = cursor_sig;
        *gate.last_light_badges = light_badges_sig;
        *gate.last_load_active = load_active;
        *gate.last_size = size;
    }

    frame.pixels_per_point = ppp;
    frame.screen_points = screen_points;
    let pass_ms = if *gate.pass_ever_ran && hud_due {
        pass_clock.elapsed().as_secs_f32() * 1000.0
    } else {
        0.0
    };
    hud.timing.record(pass_ms);

    if !frame.panel.shapes.is_empty() {
        gate.first_shapes_logged.log(|| {
            info!(
                "极薄视口 HUD 首帧绘制：shapes {}，ppp {ppp}，屏 {:.0}×{:.0}pt",
                frame.panel.shapes.len(),
                frame.screen_points.x,
                frame.screen_points.y,
            );
        });
    }
}
