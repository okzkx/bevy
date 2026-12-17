//! BRP 虚拟鼠标向交互层提交的独立输入通道（[`RemoteMouseFeed`]）及单帧消费快照（[`RemoteFrameInput`]）。

use bevy::{input::mouse::MouseButton, math::DVec2, prelude::*};

/// BRP 虚拟鼠标向交互层提交的独立输入通道。
///
/// `remote/edit/mouse.rs` 在向 `Messages<WindowEvent>` 注入的同时同步写入本资源：
/// 一方面为原始增量拖拽补齐物理像素差值，另一方面让仲裁器无需猜测即可把虚拟鼠标
/// 与本地物理键鼠精确分开。
#[derive(Resource, Default, Debug, Clone)]
pub struct RemoteMouseFeed {
    /// 上一次虚拟 `mouse_move` 对应的物理像素坐标；首次移动不产生跳变增量。
    last_physical_pos: Option<DVec2>,
    /// 本帧累积的虚拟物理像素增量（在 `Update` 消费后清零）。
    pending_motion: Vec2,
    /// 本帧累积的虚拟滚轮行数（在 `Update` 消费后清零）。
    pending_scroll_lines: f32,
    /// 虚拟按键当前按住状态（左/右/中）。
    held: [bool; 3],
    /// 本帧虚拟按下边沿（左/右/中）。
    just_pressed: [bool; 3],
    /// 本帧虚拟抬起边沿（左/右/中）。
    just_released: [bool; 3],
    /// 虚拟鼠标活动递增序号（每次写入递增，供纯只读观测判断是否有新输入）。
    activity_seq: u64,
}

impl RemoteMouseFeed {
    /// 最近一次虚拟移动记录的物理像素坐标（`None` = 尚未收到虚拟移动）。
    pub fn last_physical_pos(&self) -> Option<DVec2> {
        self.last_physical_pos
    }

    /// 虚拟按键当前按住状态（顺序：左/右/中）。
    pub fn held_buttons(&self) -> [bool; 3] {
        self.held
    }

    /// 本帧尚未被 `take_frame` 排空的虚拟按下边沿（顺序：左/右/中）。
    pub fn just_pressed_buttons(&self) -> [bool; 3] {
        self.just_pressed
    }

    /// 虚拟输入活动序号（每次移动/按键/滚轮递增）。
    pub fn activity_seq(&self) -> u64 {
        self.activity_seq
    }

    fn bump_activity(&mut self) {
        self.activity_seq = self.activity_seq.wrapping_add(1);
    }

    pub(super) fn button_slot(button: MouseButton) -> Option<usize> {
        match button {
            MouseButton::Left => Some(0),
            MouseButton::Right => Some(1),
            MouseButton::Middle => Some(2),
            _ => None,
        }
    }

    /// 记录一次虚拟光标移动（物理像素坐标），已有前值时累积差值增量。
    pub fn record_move(&mut self, physical_pos: DVec2) {
        if let Some(prev) = self.last_physical_pos {
            let d = physical_pos - prev;
            self.pending_motion += Vec2::new(d.x as f32, d.y as f32);
        }
        self.last_physical_pos = Some(physical_pos);
        self.bump_activity();
    }

    /// 记录一次虚拟按键按下或抬起。
    pub fn record_button(&mut self, button: MouseButton, pressed: bool) {
        let Some(slot) = Self::button_slot(button) else {
            return;
        };
        if pressed {
            if !self.held[slot] {
                self.just_pressed[slot] = true;
            }
            self.held[slot] = true;
        } else {
            if self.held[slot] {
                self.just_released[slot] = true;
            }
            self.held[slot] = false;
        }
        self.bump_activity();
    }

    /// 释放全部虚拟按住键（对应 `mouse_button(all=true)` 或失焦保险）。
    pub fn release_all(&mut self) {
        for slot in 0..3 {
            if self.held[slot] {
                self.just_released[slot] = true;
                self.held[slot] = false;
            }
        }
        self.bump_activity();
    }

    /// 记录一次虚拟滚轮（已换算为行数）。
    pub fn record_scroll_lines(&mut self, lines: f32) {
        self.pending_scroll_lines += lines;
        self.bump_activity();
    }

    /// 取出本帧单帧快照并排空边沿与脉冲计数（保持 `held` 与 `last_physical_pos`）。
    pub(super) fn take_frame(&mut self) -> RemoteFrameInput {
        RemoteFrameInput {
            motion: std::mem::take(&mut self.pending_motion),
            scroll_lines: std::mem::take(&mut self.pending_scroll_lines),
            held: self.held,
            just_pressed: std::mem::take(&mut self.just_pressed),
            just_released: std::mem::take(&mut self.just_released),
        }
    }

    /// 失焦/最小化时清理按住与瞬态脉冲，保留位置基准免于回窗误判。
    pub(super) fn clear_transient(&mut self) {
        self.pending_motion = Vec2::ZERO;
        self.pending_scroll_lines = 0.0;
        self.held = [false; 3];
        self.just_pressed = [false; 3];
        self.just_released = [false; 3];
    }
}

/// 单个 `Update` 帧内消费到的 Remote 虚拟鼠标输入快照。
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RemoteFrameInput {
    pub motion: Vec2,
    pub scroll_lines: f32,
    pub held: [bool; 3],
    pub just_pressed: [bool; 3],
    pub just_released: [bool; 3],
}

impl RemoteFrameInput {
    pub fn pressed(&self, button: MouseButton) -> bool {
        RemoteMouseFeed::button_slot(button).is_some_and(|i| self.held[i])
    }

    pub fn just_pressed(&self, button: MouseButton) -> bool {
        RemoteMouseFeed::button_slot(button).is_some_and(|i| self.just_pressed[i])
    }

    pub fn just_released(&self, button: MouseButton) -> bool {
        RemoteMouseFeed::button_slot(button).is_some_and(|i| self.just_released[i])
    }

    pub fn has_activity(&self) -> bool {
        self.motion != Vec2::ZERO
            || self.scroll_lines.abs() > 1e-6
            || self.held.iter().any(|&v| v)
            || self.just_pressed.iter().any(|&v| v)
            || self.just_released.iter().any(|&v| v)
    }
}

#[cfg(test)]
mod tests {
    use super::RemoteMouseFeed;
    use bevy::math::{DVec2, Vec2};

    #[test]
    fn remote_mouse_feed_first_move_has_no_jump_then_accumulates_delta() {
        let mut feed = RemoteMouseFeed::default();
        feed.record_move(DVec2::new(400.0, 300.0));
        let f0 = feed.take_frame();
        assert_eq!(f0.motion, Vec2::ZERO);

        feed.record_move(DVec2::new(450.0, 320.0));
        feed.record_move(DVec2::new(460.0, 310.0));
        let f1 = feed.take_frame();
        assert_eq!(f1.motion, Vec2::new(60.0, 10.0));
    }
}
