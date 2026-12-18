//! Indirect 命令组装诊断账面（只进计量，不驱动绘制）。

use bevy::prelude::Resource;

/// 组装诊断读数（帧备料刷新，egui 面板/BRP 读）。命令内容在 `DEVICE_LOCAL`，
/// 计数由 CPU 账本与可见统计推得：命令条数 = 在场行数，`instanceCount=0` 条数 = 在场行数 − 可见数。
#[derive(Resource, Default, Clone, Copy, Debug)]
pub struct IndirectStats {
    /// 本帧录制层的场景绘制 API 调用数（恒 1 或 0）。
    pub draw_calls_recorded: u32,
    /// GPU 侧命令条数（= 本帧在场行数）。
    pub command_count: u32,
    /// `instanceCount=0` 的命令条数（不可见行）。
    pub zero_instance_count: u32,
    /// 账本走访行数（O(N) 走访如实计量）。
    pub walk_rows: usize,
    /// 暂缓行数（与 DrawList 语义一致：不在场环 = 不画）。
    pub pending_rows: usize,
}
