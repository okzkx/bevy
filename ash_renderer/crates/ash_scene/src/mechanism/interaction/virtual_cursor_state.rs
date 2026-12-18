//! 远程虚拟鼠标 2D 光标的纯数据可见状态与高 DPI 坐标换算（零 egui / 零 Vulkan 依赖）。
//!
//! 每帧在 `Update` 的 [`VirtualCursorSet`] 内只读消费 [`RemoteMouseFeed`]、[`VirtualCursorSettings`]
//! 与主窗口尺寸/DPI，产出 [`VirtualCursorState`] 供 `overlay` 绘制与 `remote` 查询。

use bevy::{
    math::DVec2,
    prelude::*,
    window::{PrimaryWindow, Window},
};

use ash_macros::system;

use super::remote_mouse_feed::RemoteMouseFeed;
use super::virtual_cursor_settings::VirtualCursorSettings;

/// 点击瞬间波纹持续时长（秒）。
const CLICK_PULSE_SECS: f32 = 0.25;
/// 静止超时隐藏前末尾淡出窗时长（秒）。
const FADE_OUT_SECS: f32 = 0.30;
/// 单帧最大推进步长上限（秒），避免长加载/卡顿帧一次性跳到超时。
const MAX_STEP_DT: f32 = 0.25;

/// 虚拟光标状态更新系统集：排在 `overlay` 绘制之前、`camera_control` 消费边沿之前。
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct VirtualCursorSet;

/// 用于 `overlay` 节拍门控的虚拟光标视觉签名：签名相同即可跳过重跑 egui pass。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualCursorVisualKey {
    /// 量化后的逻辑坐标（0.05 pt 粒度，兼顾像素精度与浮点防抖）。
    pos_q: [i32; 2],
    /// 左/右/中按键按住态。
    held: [bool; 3],
    /// 量化后的不透明度（0..=255）。
    alpha_q: u8,
    /// 量化后的点击波纹强度（0..=64）。
    pulse_q: u8,
    /// 最近点击的按键槽（0=左, 1=右, 2=中）。
    click_button: Option<u8>,
    /// 量化后的缩放倍数（0.01 粒度）。
    scale_q: u16,
}

/// 远程虚拟鼠标 2D 光标的逐帧只读观测状态。
#[derive(Resource, Debug, Clone, Copy)]
pub struct VirtualCursorState {
    /// 当前是否应当在画面上画出虚拟光标。
    pub visible: bool,
    /// 换算后的逻辑坐标是否落在主窗口可见范围内。
    pub in_bounds: bool,
    /// 当前不透明度（`0.0..=1.0`，超时末尾平滑淡出）。
    pub alpha: f32,
    /// 换算后的窗口逻辑坐标（points 域，左上原点）。
    pub logical_pos: Option<Vec2>,
    /// 原始物理像素坐标（与 `RemoteMouseFeed` 同源）。
    pub physical_pos: Option<DVec2>,
    /// 最近一次换算采用的窗口 DPI 缩放系数（`pixels_per_point`）。
    pub scale_factor: f32,
    /// 当前虚拟按键按住态（顺序：左/右/中）。
    pub held: [bool; 3],
    /// 距上次虚拟输入经过的空闲秒数（按住任意键期间保持 0）。
    pub idle_secs: f32,
    /// 点击瞬间的波纹剩余强度（`0.0..=1.0`，`0.0` = 无动画）。
    pub click_pulse: f32,
    /// 触发当前波纹的按键槽（`0=左, 1=右, 2=中`）。
    pub last_click_button: Option<u8>,
    /// 已同步到的 `RemoteMouseFeed::activity_seq()`。
    pub activity_seq: u64,
}

impl Default for VirtualCursorState {
    fn default() -> Self {
        Self {
            visible: false,
            in_bounds: false,
            alpha: 0.0,
            logical_pos: None,
            physical_pos: None,
            scale_factor: 1.0,
            held: [false; 3],
            idle_secs: 0.0,
            click_pulse: 0.0,
            last_click_button: None,
            activity_seq: 0,
        }
    }
}

/// 高 DPI 物理像素坐标 → 窗口逻辑坐标（points 域，左上原点）。
/// 与 `Window::cursor_position()` 保持同一除数口径；非法缩放或非有限值返回 `None`。
pub fn physical_to_logical(physical: DVec2, scale_factor: f32) -> Option<Vec2> {
    if !scale_factor.is_finite()
        || scale_factor <= 0.0
        || !physical.x.is_finite()
        || !physical.y.is_finite()
    {
        return None;
    }
    let scale = scale_factor as f64;
    let logical = Vec2::new((physical.x / scale) as f32, (physical.y / scale) as f32);
    (logical.x.is_finite() && logical.y.is_finite()).then_some(logical)
}

/// 推进虚拟光标状态所需的单帧只读输入快照。
#[derive(Debug, Clone, Copy)]
pub struct VirtualCursorInput {
    pub physical_pos: Option<DVec2>,
    pub held: [bool; 3],
    pub just_pressed: [bool; 3],
    pub activity_seq: u64,
    pub window_logical: Option<Vec2>,
    pub scale_factor: f32,
    pub dt: f32,
}

impl VirtualCursorState {
    /// 按单帧只读输入推进虚拟光标可见态、逻辑坐标、空闲计时与点击波纹。
    pub fn advance(&mut self, settings: &VirtualCursorSettings, input: VirtualCursorInput) {
        let VirtualCursorInput {
            physical_pos,
            held,
            just_pressed,
            activity_seq,
            window_logical,
            scale_factor,
            dt,
        } = input;
        let step_dt = if dt.is_finite() {
            dt.clamp(0.0, MAX_STEP_DT)
        } else {
            0.0
        };
        let had_new_activity = activity_seq != self.activity_seq;
        if had_new_activity {
            self.activity_seq = activity_seq;
            self.idle_secs = 0.0;
        }
        if let Some(slot) = just_pressed.iter().position(|&pressed| pressed) {
            self.click_pulse = 1.0;
            self.last_click_button = Some(slot as u8);
        } else if self.click_pulse > 0.0 {
            self.click_pulse = (self.click_pulse - step_dt / CLICK_PULSE_SECS).max(0.0);
        }

        let any_held = held.iter().any(|&pressed| pressed);
        if any_held {
            self.idle_secs = 0.0;
        } else if !had_new_activity && physical_pos.is_some() {
            self.idle_secs += step_dt;
        }

        self.physical_pos = physical_pos;
        self.held = held;
        self.scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        self.logical_pos = physical_pos.and_then(|pos| physical_to_logical(pos, scale_factor));
        self.in_bounds = match (self.logical_pos, window_logical) {
            (Some(pos), Some(size)) if size.x > 0.0 && size.y > 0.0 => {
                pos.x >= 0.0 && pos.y >= 0.0 && pos.x <= size.x && pos.y <= size.y
            }
            _ => false,
        };

        if !settings.enabled || !self.in_bounds {
            self.visible = false;
            self.alpha = 0.0;
            if !settings.enabled {
                self.click_pulse = 0.0;
            }
            return;
        }

        if settings.idle_timeout_secs > 0.0 && !any_held {
            if self.idle_secs >= settings.idle_timeout_secs {
                self.visible = false;
                self.alpha = 0.0;
                self.click_pulse = 0.0;
                return;
            }
            let fade_window = FADE_OUT_SECS
                .min(settings.idle_timeout_secs * 0.5)
                .max(1e-4);
            let remaining = settings.idle_timeout_secs - self.idle_secs;
            self.alpha = if remaining < fade_window {
                (remaining / fade_window).clamp(0.0, 1.0)
            } else {
                1.0
            };
        } else {
            self.alpha = 1.0;
        }
        self.visible = self.alpha > 0.0;
    }

    /// 生成供 `overlay` 节拍门控比对的视觉签名；不可见时返回 `None`。
    pub fn visual_signature(&self, scale: f32) -> Option<VirtualCursorVisualKey> {
        if !self.visible {
            return None;
        }
        let pos = self.logical_pos?;
        Some(VirtualCursorVisualKey {
            pos_q: [(pos.x * 20.0).round() as i32, (pos.y * 20.0).round() as i32],
            held: self.held,
            alpha_q: (self.alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            pulse_q: (self.click_pulse.clamp(0.0, 1.0) * 64.0).round() as u8,
            click_button: (self.click_pulse > 0.0)
                .then_some(self.last_click_button)
                .flatten(),
            scale_q: (scale.clamp(0.1, 10.0) * 100.0).round() as u16,
        })
    }
}

/// Update（[`VirtualCursorSet`]）：只读同步虚拟鼠标的逻辑坐标、按键态与静止超时状态。
#[system]
pub(super) fn update_virtual_cursor(
    feed: Res<RemoteMouseFeed>,
    settings: Res<VirtualCursorSettings>,
    time: Res<Time>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut state: ResMut<VirtualCursorState>,
) {
    let mut clamped = *settings;
    clamped.clamp_all();
    let (window_logical, scale_factor) = match windows.single() {
        Ok(window) => (
            Some(Vec2::new(window.width(), window.height())),
            window.scale_factor(),
        ),
        Err(_) => (None, 1.0),
    };
    state.advance(
        &clamped,
        VirtualCursorInput {
            physical_pos: feed.last_physical_pos(),
            held: feed.held_buttons(),
            just_pressed: feed.just_pressed_buttons(),
            activity_seq: feed.activity_seq(),
            window_logical,
            scale_factor,
            dt: time.delta_secs(),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::mouse::MouseButton;

    #[test]
    fn physical_to_logical_scales_accurately_across_dpi() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let expected = Vec2::new(320.5, 180.25);
            let physical = DVec2::new(
                expected.x as f64 * scale as f64,
                expected.y as f64 * scale as f64,
            );
            let actual = physical_to_logical(physical, scale).expect("合法 DPI 应返回逻辑坐标");
            assert!((actual.x - expected.x).abs() < 1e-4);
            assert!((actual.y - expected.y).abs() < 1e-4);
        }
        assert!(physical_to_logical(DVec2::new(100.0, 100.0), 0.0).is_none());
        assert!(physical_to_logical(DVec2::new(f64::NAN, 100.0), 1.0).is_none());
    }

    #[test]
    fn hidden_without_remote_input_or_when_disabled() {
        let mut state = VirtualCursorState::default();
        let mut settings = VirtualCursorSettings::default();
        let win = Some(Vec2::new(1280.0, 720.0));

        state.advance(
            &settings,
            VirtualCursorInput {
                physical_pos: None,
                held: [false; 3],
                just_pressed: [false; 3],
                activity_seq: 0,
                window_logical: win,
                scale_factor: 1.25,
                dt: 0.016,
            },
        );
        assert!(!state.visible);

        state.advance(
            &settings,
            VirtualCursorInput {
                physical_pos: Some(DVec2::new(500.0, 250.0)),
                held: [false; 3],
                just_pressed: [false; 3],
                activity_seq: 1,
                window_logical: win,
                scale_factor: 1.25,
                dt: 0.016,
            },
        );
        assert!(state.visible);
        assert_eq!(state.logical_pos, Some(Vec2::new(400.0, 200.0)));

        settings.enabled = false;
        state.advance(
            &settings,
            VirtualCursorInput {
                physical_pos: Some(DVec2::new(500.0, 250.0)),
                held: [true, false, false],
                just_pressed: [false; 3],
                activity_seq: 1,
                window_logical: win,
                scale_factor: 1.25,
                dt: 0.016,
            },
        );
        assert!(!state.visible);
        assert_eq!(state.alpha, 0.0);
    }

    #[test]
    fn out_of_bounds_after_window_resize_hides_cursor() {
        let mut state = VirtualCursorState::default();
        let settings = VirtualCursorSettings {
            enabled: true,
            idle_timeout_secs: 0.0,
            scale: 1.0,
        };
        // 逻辑 (1000, 500) 在 1280x720 窗口内可见
        state.advance(
            &settings,
            VirtualCursorInput {
                physical_pos: Some(DVec2::new(1250.0, 625.0)),
                held: [false; 3],
                just_pressed: [false; 3],
                activity_seq: 1,
                window_logical: Some(Vec2::new(1280.0, 720.0)),
                scale_factor: 1.25,
                dt: 0.016,
            },
        );
        assert!(state.visible && state.in_bounds);

        // 窗口缩小到 800x600 后同一坐标越界隐藏
        state.advance(
            &settings,
            VirtualCursorInput {
                physical_pos: Some(DVec2::new(1250.0, 625.0)),
                held: [false; 3],
                just_pressed: [false; 3],
                activity_seq: 1,
                window_logical: Some(Vec2::new(800.0, 600.0)),
                scale_factor: 1.25,
                dt: 0.016,
            },
        );
        assert!(!state.visible && !state.in_bounds);
    }

    #[test]
    fn held_button_prevents_timeout_and_release_fades_out() {
        let mut state = VirtualCursorState::default();
        let settings = VirtualCursorSettings {
            enabled: true,
            idle_timeout_secs: 1.0,
            scale: 1.0,
        };
        let win = Some(Vec2::new(1280.0, 720.0));
        let pos = Some(DVec2::new(300.0, 300.0));

        // 按下左键：触发波纹并开始保持可见
        state.advance(
            &settings,
            VirtualCursorInput {
                physical_pos: pos,
                held: [true, false, false],
                just_pressed: [true, false, false],
                activity_seq: 1,
                window_logical: win,
                scale_factor: 1.0,
                dt: 0.016,
            },
        );
        assert!(state.visible);
        assert_eq!(state.click_pulse, 1.0);
        assert_eq!(state.last_click_button, Some(0));

        // 持续按住超过 1.5 秒：不应超时隐藏，波纹自然衰减归零
        for _ in 0..10 {
            state.advance(
                &settings,
                VirtualCursorInput {
                    physical_pos: pos,
                    held: [true, false, false],
                    just_pressed: [false; 3],
                    activity_seq: 1,
                    window_logical: win,
                    scale_factor: 1.0,
                    dt: 0.15,
                },
            );
        }
        assert!(state.visible);
        assert_eq!(state.alpha, 1.0);
        assert_eq!(state.idle_secs, 0.0);
        assert_eq!(state.click_pulse, 0.0);

        // 松开按键后进入静止计时，进入末尾淡出窗口再彻底隐藏
        state.advance(
            &settings,
            VirtualCursorInput {
                physical_pos: pos,
                held: [false; 3],
                just_pressed: [false; 3],
                activity_seq: 2,
                window_logical: win,
                scale_factor: 1.0,
                dt: 0.016,
            },
        );
        for _ in 0..4 {
            state.advance(
                &settings,
                VirtualCursorInput {
                    physical_pos: pos,
                    held: [false; 3],
                    just_pressed: [false; 3],
                    activity_seq: 2,
                    window_logical: win,
                    scale_factor: 1.0,
                    dt: 0.21,
                },
            );
        }
        assert!(state.visible);
        assert!(state.alpha > 0.0 && state.alpha < 1.0, "应处于末尾淡出期");

        state.advance(
            &settings,
            VirtualCursorInput {
                physical_pos: pos,
                held: [false; 3],
                just_pressed: [false; 3],
                activity_seq: 2,
                window_logical: win,
                scale_factor: 1.0,
                dt: 0.25,
            },
        );
        assert!(!state.visible);
        assert_eq!(state.alpha, 0.0);
    }

    #[test]
    fn remote_mouse_feed_observation_preserves_input_semantics() {
        let mut feed = RemoteMouseFeed::default();
        assert_eq!(feed.activity_seq(), 0);
        assert!(feed.last_physical_pos().is_none());

        feed.record_move(DVec2::new(100.0, 200.0));
        feed.record_button(MouseButton::Left, true);
        assert_eq!(feed.activity_seq(), 2);
        assert_eq!(feed.last_physical_pos(), Some(DVec2::new(100.0, 200.0)));
        assert_eq!(feed.held_buttons(), [true, false, false]);
        assert_eq!(feed.just_pressed_buttons(), [true, false, false]);

        let frame = feed.take_frame();
        assert!(frame.just_pressed(MouseButton::Left));
        assert!(frame.pressed(MouseButton::Left));
        assert_eq!(feed.held_buttons(), [true, false, false]);
        assert_eq!(feed.just_pressed_buttons(), [false; 3]);
    }
}
