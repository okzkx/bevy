//! 直接光方向页：太阳方位角 / 仰角 / 照度滑杆 + 同帧读数 + 只读预设。
//!
//! 写回口径与中键拖拽（`light_control`）、BRP `sun_set` 完全同源：面板产出
//! [`DirectLightEdit`]，由 pass 用 [`crate::scene::apply_sun_rotation`] 写回
//! `SunOrbit` + `Transform`，仰角走同一 [`clamp_elevation`]。未触碰滑杆时零写路径。
//!
//! 读数用**本帧编辑后的值**算（与写回同一次夹取），所以滑杆一动读数当场跟随，
//! 不必等下一帧。

use bevy::prelude::*;

use crate::overlay::widgets::axis_gizmo::AxisGizmoSettings;
use crate::render::post_config::TodKeyframe;
use crate::render::{LightGizmoSettings, LightGizmoStats};
use crate::scene::{clamp_elevation, default_light_rotation, SunOrbit, OUTDOOR_SUN};

/// 面板角（度）→ 写回目标：方位归一 `[0,360)`、仰角同一 [`clamp_elevation`] 夹取。
///
/// 读数与写回共用本函数，所以滑杆一动，读数就是写回后的真值。
pub(super) fn target_orbit(azimuth_deg: f32, elevation_deg: f32) -> SunOrbit {
    SunOrbit {
        azimuth: azimuth_deg.rem_euclid(360.0).to_radians(),
        elevation: clamp_elevation(elevation_deg.to_radians()),
    }
}

/// 直接光页的跨帧 UI 状态（「应用到全部方向光」勾选；内存态不落盘，与渲染设置分离）。
#[derive(Resource, Debug)]
pub(super) struct DirectLightUiState {
    /// 多盏方向光时是否等量写全部（默认开）。
    pub(super) all_lights: bool,
}

impl Default for DirectLightUiState {
    fn default() -> Self {
        Self { all_lights: true }
    }
}

/// 面板一次写回：滑杆是否动过 + 目标位姿/照度 + 是否作用于全部方向光。
#[derive(Clone, Copy, Debug)]
pub(super) struct DirectLightEdit {
    /// 目标方位角（度，[0,360)）。
    pub(super) azimuth_deg: f32,
    /// 目标仰角（度，已夹 0–89）。
    pub(super) elevation_deg: f32,
    /// 目标照度（lx）。
    pub(super) illuminance: f32,
    /// 改全部等量方向光（多盏时默认开）。
    pub(super) all_lights: bool,
}

/// 直接光方向页的参数。
pub(super) struct DirectLightPage<'a> {
    /// 场景方向光盏数（0 盏显示空态；>1 盏显示等量改提示）。
    pub(super) light_count: usize,
    /// 该灯的当前球坐标（面板滑杆初值）。
    pub(super) orbit: SunOrbit,
    /// 该灯当前照度（lx）。
    pub(super) illuminance: f32,
    /// TOD 当前插值仰角（度，只读）——驱动层每帧写 `TodGradeState`。
    pub(super) tod_elevation_deg: f32,
    /// TOD 关键帧（只读预设：点一下把仰角设到该关键帧）。
    pub(super) keyframes: &'a [TodKeyframe; 5],
    /// 「应用到全部方向光」（多盏时默认开；单盏无意义但保持口径一致）。
    pub(super) all_lights: &'a mut bool,
    /// 光方向辅助盘的显隐开关（内存态）。
    pub(super) gizmo: &'a mut AxisGizmoSettings,
    /// 3D 光源 Gizmo 显示配置（与 BRP `light_gizmo_set` 同源）。
    pub(super) light_gizmo_3d: &'a mut LightGizmoSettings,
    /// 3D 光源 Gizmo 最近帧只读统计。
    pub(super) light_gizmo_stats: LightGizmoStats,
}

impl DirectLightPage<'_> {
    pub(super) fn show(self, ui: &mut egui::Ui) -> Option<DirectLightEdit> {
        ui.heading("直接光方向");
        ui.label(
            "太阳位姿写回 `SunOrbit` + 灯实体 Transform，与中键拖拽、BRP `sun_set` 同一条\
             写口径；仰角夹在地平线至天顶 1° 余量内。",
        );

        let mut edit = None;
        if self.light_count == 0 {
            ui.colored_label(
                egui::Color32::from_rgb(228, 132, 96),
                "⛔ 场景中没有方向光（空场景）：无从调方向，也不画光方向辅助盘。",
            );
        } else {
            if self.light_count > 1 {
                ui.colored_label(
                    egui::Color32::from_rgb(228, 190, 96),
                    format!(
                        "⚠ 场景有 {} 盏方向光：单灯读数取第一盏；勾选「应用到全部」时等量写全部。",
                        self.light_count
                    ),
                );
            }

            // 方位先归一到 [0,360) 再进滑杆：`SunOrbit` 允许负方位（室内默认 −27°），
            // 滑杆范围 0–360 会把负值静默夹成 0，读数就与灯的真实朝向对不上。
            let mut azimuth_deg = self.orbit.azimuth.to_degrees().rem_euclid(360.0);
            let mut elevation_deg = self.orbit.elevation.to_degrees();
            let mut illuminance = self.illuminance;
            let mut dirty = false;

            dirty |= ui
                .add(
                    egui::Slider::new(&mut azimuth_deg, 0.0..=360.0)
                        .text("方位角")
                        .suffix("°"),
                )
                .changed();
            dirty |= ui
                .add(
                    egui::Slider::new(&mut elevation_deg, 0.0..=89.0)
                        .text("仰角")
                        .suffix("°"),
                )
                .changed();
            dirty |= ui
                .add(
                    egui::Slider::new(&mut illuminance, 100.0..=200_000.0)
                        .logarithmic(true)
                        .text("照度")
                        .suffix(" lx"),
                )
                .changed();
            dirty |= ui
                .checkbox(self.all_lights, "应用到全部方向光（等量）")
                .changed();

            // 与写回同一次夹取/归一：读数即写回后的真值，滑杆一动当场跟随。
            let target = target_orbit(azimuth_deg, elevation_deg);
            let (az_deg, el_deg) = (target.azimuth.to_degrees(), target.elevation.to_degrees());
            let dir = target.sun_dir();
            let forward = -dir;

            ui.separator();
            ui.label("本帧读数（写回后的目标值）");
            ui.monospace(format!(
                "太阳方位 {az_deg:.1}°  仰角 {el_deg:.1}°  照度 {illuminance:.0} lx"
            ));
            ui.monospace(format!(
                "sun_dir = ({:+.3}, {:+.3}, {:+.3})",
                dir.x, dir.y, dir.z
            ));
            ui.monospace(format!(
                "灯 forward = ({:+.3}, {:+.3}, {:+.3})   dir·forward = {:+.3}",
                forward.x,
                forward.y,
                forward.z,
                dir.dot(forward)
            ));
            ui.monospace(format!(
                "TOD 当前插值仰角 = {:+.1}°（驱动层每帧按关键帧插值）",
                self.tod_elevation_deg
            ));

            ui.separator();
            ui.label("预设（只读常量/关键帧，点一下走同一写回）");
            ui.horizontal_wrapped(|ui| {
                let (outdoor_elev, outdoor_az, outdoor_lx) = OUTDOOR_SUN;
                if ui
                    .button(format!(
                        "户外大场景 仰角{outdoor_elev:.0}°/方位{outdoor_az:.0}°/{outdoor_lx:.0} lx"
                    ))
                    .on_hover_text("`OUTDOOR_SUN`：广场实测口径，见 camera.rs")
                    .clicked()
                {
                    azimuth_deg = outdoor_az.rem_euclid(360.0);
                    elevation_deg = clamp_elevation(outdoor_elev.to_radians()).to_degrees();
                    illuminance = outdoor_lx;
                    dirty = true;
                }
                if ui
                    .button("室内默认")
                    .on_hover_text("`lights.rs::default_light_rotation` 反解的方位/仰角")
                    .clicked()
                {
                    let orbit = SunOrbit::from_dir(-(default_light_rotation() * Vec3::NEG_Z));
                    azimuth_deg = orbit.azimuth.to_degrees();
                    elevation_deg = orbit.elevation.to_degrees();
                    dirty = true;
                }
            });
            ui.label(format!(
                "TOD 关键帧仰角：{}",
                self.keyframes
                    .iter()
                    .map(|k| format!("{:.0}°", k.elevation_deg))
                    .collect::<Vec<_>>()
                    .join(" / ")
            ));
            ui.horizontal_wrapped(|ui| {
                for k in self.keyframes {
                    if ui
                        .button(format!("仰角 {:.0}°", k.elevation_deg))
                        .on_hover_text("只设仰角，方位/照度不动；地平线下按 0° 夹取")
                        .clicked()
                    {
                        elevation_deg = clamp_elevation(k.elevation_deg.to_radians()).to_degrees();
                        dirty = true;
                    }
                }
            });

            edit = dirty.then_some(DirectLightEdit {
                azimuth_deg,
                elevation_deg,
                illuminance,
                all_lights: *self.all_lights,
            });
        }

        ui.separator();
        ui.label("辅助显示");
        let mut show_light = self.gizmo.show_light;
        if ui
            .checkbox(&mut show_light, "显示光方向辅助盘（右上角相机盘左侧）")
            .on_hover_text("纯显示：+Z 指向太阳；关掉后相机盘照旧，渲染与代数不变")
            .changed()
        {
            self.gizmo.show_light = show_light;
        }

        ui.separator();
        ui.heading("光源 3D Gizmo");
        ui.checkbox(&mut self.light_gizmo_3d.enabled, "启用光源 3D Gizmo（默认关）")
            .on_hover_text("前景实亮、被墙遮挡半透虚化；关闭时零绘制耗时、零顶点环显存");
        ui.add_enabled_ui(self.light_gizmo_3d.enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.light_gizmo_3d.show_directional, "方向光");
                ui.checkbox(&mut self.light_gizmo_3d.show_point, "点光源");
                ui.checkbox(&mut self.light_gizmo_3d.show_spot, "聚光灯");
                ui.checkbox(&mut self.light_gizmo_3d.show_emissive, "自发光面光源");
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.light_gizmo_3d.show_range, "显示衰减范围（球环/光锥）");
                ui.checkbox(&mut self.light_gizmo_3d.show_badges, "显示 2D 徽标");
            });
            ui.add(
                egui::Slider::new(&mut self.light_gizmo_3d.occluded_alpha, 0.0..=1.0)
                    .text("遮挡透视强度"),
            );
            ui.add(
                egui::Slider::new(
                    &mut self.light_gizmo_3d.emissive_power_threshold_ratio,
                    0.0..=1.0,
                )
                .text("自发光功率过滤比例"),
            )
            .on_hover_text("按当前场景最强自发光体功率的比例过滤微弱装饰光点，0 = 显示全部");
        });
        self.light_gizmo_3d.clamp_all();
        let st = self.light_gizmo_stats;
        let eff_thr = (st.emissive_max_power
            * self.light_gizmo_3d.emissive_power_threshold_ratio)
            .max(self.light_gizmo_3d.emissive_min_power);
        ui.monospace(format!(
            "方向光 {} · 点光 {} · 聚光 {} · 自发光 {}/{}（峰值 {:.1} / 门槛 {:.1}）· 线段 {}{}",
            st.directional_count,
            st.point_count,
            st.spot_count,
            st.emissive_shown,
            st.emissive_total,
            st.emissive_max_power,
            eff_thr,
            st.line_segments,
            if st.truncated { "（已截断）" } else { "" },
        ));

        edit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 方位归一 [0,360)：负角绕回、360 归零、精确角不漂。
    #[test]
    fn target_orbit_wraps_azimuth_into_0_360() {
        assert!((target_orbit(-10.0, 30.0).azimuth.to_degrees() - 350.0).abs() < 1e-4);
        assert!(target_orbit(360.0, 30.0).azimuth.abs() < 1e-4);
        assert!((target_orbit(135.0, 30.0).azimuth.to_degrees() - 135.0).abs() < 1e-4);
    }

    /// 仰角走与拖拽/BRP 同一夹取：地平线下夹 0、天顶余量夹 89°，不产生 NaN。
    #[test]
    fn target_orbit_clamps_elevation() {
        assert_eq!(target_orbit(0.0, -5.0).elevation, 0.0);
        let top = target_orbit(0.0, 95.0).elevation.to_degrees();
        assert!((top - 89.0).abs() < 1e-4, "仰角应夹到 89°，实际 {top}");
        let dir = target_orbit(0.0, 45.0).sun_dir();
        assert!(dir.is_finite(), "方向不应出现 NaN/Inf");
    }

    /// 关键帧预设只改仰角：仰角取该关键帧且夹取，方位保持原样。
    #[test]
    fn keyframe_elevation_preset_keeps_azimuth() {
        let orbit = target_orbit(135.0, 30.0);
        let preset = target_orbit(135.0, -6.0);
        assert_eq!(preset.azimuth, orbit.azimuth, "关键帧预设不该动方位");
        assert_eq!(preset.elevation, 0.0, "地平线下关键帧应夹到 0°");
    }
}
