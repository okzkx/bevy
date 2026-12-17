//! 工具窗口——相机控制页：双模式切换（场景查看 / 场景漫游）、速度/灵敏度/缩放/平滑参数、
//! 双输入源仲裁（本地键鼠 > Remote）实时状态读数与右上角视角方向指示器开关。
//! 参数范围全部引用 `crate::scene` 唯一真源，与 BRP `camera_motion_set` 同源。

use crate::overlay::widgets::axis_gizmo::AxisGizmoSettings;
use crate::scene::{
    CameraControlMode, CameraInputArbiter, CameraMotionSettings, CameraOrbit,
    VirtualCursorSettings, VirtualCursorState, BOOST_MULTIPLIER_RANGE, INSPECT_SPEED_FACTOR_RANGE,
    LOCAL_HOLD_SECS_RANGE, LOOK_SENSITIVITY_RANGE, MAX_DT_RANGE, ROAM_SPEED_RANGE,
    ROAM_WHEEL_STEP_RANGE, SLOW_MULTIPLIER_RANGE, SMOOTHING_RANGE, VIRTUAL_CURSOR_SCALE_RANGE,
    VIRTUAL_CURSOR_TIMEOUT_RANGE, ZOOM_STEP_RANGE,
};

/// 相机控制页：由 [`super::ToolWindowParams::show`] 按帧组装。
pub(super) struct CameraPage<'a> {
    pub(super) settings: &'a mut CameraMotionSettings,
    pub(super) arbiter: &'a CameraInputArbiter,
    pub(super) orbit: Option<CameraOrbit>,
    pub(super) gizmo: &'a mut AxisGizmoSettings,
    pub(super) virtual_cursor: &'a mut VirtualCursorSettings,
    pub(super) virtual_cursor_state: &'a VirtualCursorState,
}

impl CameraPage<'_> {
    pub(super) fn show(self, ui: &mut egui::Ui) {
        ui.label("消费端模式（共用同一球坐标，无缝切换不跳位）");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.settings.mode,
                CameraControlMode::Inspect,
                CameraControlMode::Inspect.label(),
            );
            ui.selectable_value(
                &mut self.settings.mode,
                CameraControlMode::Roam,
                CameraControlMode::Roam.label(),
            );
        });
        match self.settings.mode {
            CameraControlMode::Inspect => {
                ui.small("查看模式：左键环绕 · 右键原地环视 · Shift+中键 1:1 抓取平移 · 滚轮缩放半径（按住右键时滚轮调漫游速度）· WASDQE 随观察距离自适应移动");
            }
            CameraControlMode::Roam => {
                ui.small("漫游模式：WASDQE 恒速移动（与半径解耦）· 左/右键鼠标转向 · Shift 加速 / Ctrl 慢速 · 滚轮实时调速 · Shift+中键平移");
            }
        }
        ui.small("输入源优先级：本地键鼠 > Remote（裸中键留给方向光旋转，按下瞬间锁死归属）");

        ui.separator();
        ui.label("移动与转向参数（内存态，重启恢复默认）");
        ui.add(
            egui::Slider::new(&mut self.settings.roam_speed, ROAM_SPEED_RANGE)
                .logarithmic(true)
                .text("漫游恒定速度")
                .suffix(" m/s"),
        );
        ui.add(
            egui::Slider::new(
                &mut self.settings.inspect_speed_factor,
                INSPECT_SPEED_FACTOR_RANGE,
            )
            .text("查看距离速度系数")
            .suffix(" ×r/s"),
        );
        ui.add(
            egui::Slider::new(&mut self.settings.boost_multiplier, BOOST_MULTIPLIER_RANGE)
                .text("Shift 加速乘子")
                .suffix(" ×"),
        );
        ui.add(
            egui::Slider::new(&mut self.settings.slow_multiplier, SLOW_MULTIPLIER_RANGE)
                .text("Ctrl 慢速乘子")
                .suffix(" ×"),
        );
        ui.add(
            egui::Slider::new(&mut self.settings.look_sensitivity, LOOK_SENSITIVITY_RANGE)
                .text("鼠标转向灵敏度")
                .suffix(" ×"),
        );
        ui.add(
            egui::Slider::new(&mut self.settings.zoom_step, ZOOM_STEP_RANGE)
                .text("滚轮缩放因子"),
        );
        ui.add(
            egui::Slider::new(&mut self.settings.roam_wheel_step, ROAM_WHEEL_STEP_RANGE)
                .text("漫游滚轮调速步进")
                .suffix(" ×/格"),
        );
        ui.add(
            egui::Slider::new(&mut self.settings.max_dt, MAX_DT_RANGE)
                .text("单帧步长上限")
                .suffix(" s"),
        );
        ui.add(
            egui::Slider::new(&mut self.settings.smoothing, SMOOTHING_RANGE)
                .text("移动平滑（0 = 关）"),
        )
        .on_hover_text("默认 0 立即响应；开启后带 1e-4 死区停稳，不打断 SCGI 静态收敛");
        ui.add(
            egui::Slider::new(&mut self.settings.local_hold_secs, LOCAL_HOLD_SECS_RANGE)
                .text("键鼠优先冷却窗")
                .suffix(" s"),
        )
        .on_hover_text("本地键鼠最后一次操作后压制 Remote 相机操控的保持时长");

        if ui.button("恢复默认参数").clicked() {
            *self.settings = CameraMotionSettings::default();
        }
        self.settings.clamp_all();

        ui.separator();
        ui.label("实时状态读数");
        let drag_label = self
            .arbiter
            .dragging_kind
            .map_or("none", |k| k.as_str());
        ui.monospace(format!(
            "输入源 {}  本地持有 {}  冷却剩余 {:.2}s  拖拽 {}",
            self.arbiter.active_source.as_str(),
            if self.arbiter.is_local_active() { "是" } else { "否" },
            self.arbiter.local_hold_remaining,
            drag_label,
        ));
        if let Some(orbit) = self.orbit {
            let pos = orbit.target + orbit.offset();
            ui.monospace(format!(
                "yaw {:+.1}°  pitch {:+.1}°  radius {:.2} m",
                orbit.yaw.to_degrees(),
                orbit.pitch.to_degrees(),
                orbit.radius,
            ));
            ui.monospace(format!(
                "target ({:+.2}, {:+.2}, {:+.2})  pos ({:+.2}, {:+.2}, {:+.2})",
                orbit.target.x, orbit.target.y, orbit.target.z, pos.x, pos.y, pos.z,
            ));
        } else {
            ui.weak("主相机缺席");
        }

        ui.separator();
        ui.label("辅助显示");
        let mut show_camera = self.gizmo.show_camera;
        if ui
            .checkbox(&mut show_camera, "显示视角方向坐标轴（右上角相机盘）")
            .on_hover_text("纯显示：关掉后相机盘不画；两盘全关后转相机不再触发 egui 重建")
            .changed()
        {
            self.gizmo.show_camera = show_camera;
        }
        ui.checkbox(&mut self.virtual_cursor.enabled, "显示远程虚拟鼠标 2D 光标")
            .on_hover_text(
                "纯显示：在画面最顶层叠加远程虚拟鼠标落点与左/中/右键按压状态，不改输入通路；关闭后零残留",
            );
        ui.add(
            egui::Slider::new(
                &mut self.virtual_cursor.idle_timeout_secs,
                VIRTUAL_CURSOR_TIMEOUT_RANGE,
            )
            .text("虚拟光标静止隐藏")
            .suffix(" s"),
        )
        .on_hover_text("远程无新操作且未按住按键时，超过该秒数自动淡出隐藏；设为 0 表示常驻显示");
        ui.add(
            egui::Slider::new(&mut self.virtual_cursor.scale, VIRTUAL_CURSOR_SCALE_RANGE)
                .text("虚拟光标缩放倍数")
                .suffix(" ×"),
        );
        self.virtual_cursor.clamp_all();
        let pos_text = self
            .virtual_cursor_state
            .logical_pos
            .map_or_else(|| "无".to_owned(), |p| format!("({:.1}, {:.1}) pt", p.x, p.y));
        let held = self.virtual_cursor_state.held;
        let held_text = match held {
            [false, false, false] => "无",
            [true, false, false] => "左键",
            [false, true, false] => "右键",
            [false, false, true] => "中键",
            [true, true, false] => "左+右",
            [true, false, true] => "左+中",
            [false, true, true] => "右+中",
            [true, true, true] => "左+右+中",
        };
        ui.monospace(format!(
            "虚拟光标 {}  落点 {}  按键 {}  空闲 {:.1}s",
            if self.virtual_cursor_state.visible {
                "可见"
            } else {
                "隐藏"
            },
            pos_text,
            held_text,
            self.virtual_cursor_state.idle_secs,
        ));
    }
}
