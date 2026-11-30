//! 光线求交页（②）：TLAS 总开关、调试图子视图与调试图开关。
//! 之前这三项只能走 BRP `ray_tracing_set`，这里给出与其它 feature 同形的面板入口；
//! 控件就地写 [`RayTracingSettings`]，`draw_frame` 每帧照资源准备 TLAS / 调试图。
//!
//! 视图号与 `ray_tracing_dump` 的解码一致：0 = 命中距离 t，1 = 世界法线，
//! 2 = 实例槽 hash。

use crate::render::{FrameTrace, RayTracingSettings, SegmentId};

/// 调试图子视图（名称与 `ray_tracing_dump` 解码一致）。
const VIEWS: &[(u32, &str)] = &[
    (0, "命中距离 t"),
    (1, "世界法线"),
    (2, "实例槽 hash"),
];

/// 光线求交页的一次构建输入；设置资源可能不存在（能力未初始化）。
pub(in crate::overlay) struct RayTracingPage<'a> {
    pub(in crate::overlay) settings: Option<&'a mut RayTracingSettings>,
    pub(in crate::overlay) trace: &'a FrameTrace,
}

impl RayTracingPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self { settings, trace } = self;
        let tlas = trace.status(SegmentId::RayTracingTlas);
        let debug = trace.status(SegmentId::RayTracingDebug);
        ui.horizontal(|ui| {
            ui.strong("本帧状态");
            ui.monospace(format!(
                "TLAS {} / 调试图 {}",
                tlas.state.label(),
                debug.state.label()
            ));
        });
        ui.monospace("BRP: ash_renderer/ray_tracing_set / ray_tracing_dump");
        ui.separator();
        let Some(settings) = settings else {
            ui.weak("未就绪：RayTracingSettings 资源不存在（当前设备/启动方式未初始化光线求交）。");
            return;
        };
        ui.checkbox(&mut settings.enabled, "光线求交（TLAS + 主射线）");
        ui.small("关 = 不备 TLAS、不录主射线 pass；调试图随之跳过。");
        ui.separator();
        ui.checkbox(&mut settings.debug, "录全屏调试图（ray_tracing_dump）");
        ui.add_enabled_ui(settings.debug, |ui| {
            ui.horizontal(|ui| {
                ui.label("子视图");
                for &(view, name) in VIEWS {
                    ui.radio_value(&mut settings.view, view, name);
                }
            });
        });
        ui.small("调试图只在取证时打开；TLAS 仍随总开关运行。");
    }
}
