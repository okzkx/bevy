//! 工具窗口共享读数换算与资源装配入口。

use bevy::prelude::*;

use crate::overlay::widgets::axis_gizmo::AxisGizmoSettings;
use crate::render::MonitorHistory;

use super::color::ColorPageState;
use super::direct_light::DirectLightUiState;
use super::entity_tree::{
    EntityTreeState, SelectedDetails, SelectedEntity, TexturePreviewHandles, TextureThumbnails,
    TransformDragCache,
};
use super::frame_stats::{FpsMeter, PerfPanelCache};
use super::pipeline_overview::PipelinePageState;
use super::window_state::ToolWindowState;

/// 字节 → MiB（读数行显示口径）。
pub(super) fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// 字节 → GiB（读数行显示口径）。
pub(super) fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

/// Startup：工具窗口各页的状态资源落地（着色模式由 driver 的宿主插件插入）。
pub(in crate::overlay) fn insert_tool_window_resources(commands: &mut Commands) {
    commands.insert_resource(ToolWindowState::loaded());
    commands.insert_resource(SelectedEntity::default());
    // 默认脏 = 首帧激活时立树
    commands.insert_resource(EntityTreeState::default());
    // 采集系统按页激活重写，Startup 先落空壳
    commands.insert_resource(SelectedDetails::default());
    commands.insert_resource(TransformDragCache::default());
    // 贴图预览：采集侧缩略图缓存 + UI 侧句柄缓存
    commands.insert_resource(TextureThumbnails::default());
    commands.insert_resource(TexturePreviewHandles::default());
    commands.insert_resource(FpsMeter::default());
    // 随 fps 快照节奏采样，窗口显隐不影响记账
    commands.insert_resource(MonitorHistory::default());
    commands.insert_resource(PerfPanelCache::default());
    // 颜色校验：CbCr 热力图纹理缓存（快照帧号换图）
    commands.insert_resource(ColorPageState::default());
    // 管线总览：子行折叠态
    commands.insert_resource(PipelinePageState::default());
    // 直接光方向页：跨帧「应用到全部」勾选 + 光方向辅助盘显隐（内存态）
    commands.insert_resource(DirectLightUiState::default());
    commands.insert_resource(AxisGizmoSettings::default());
}
