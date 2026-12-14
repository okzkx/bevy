//! 环境光遮蔽页（④.6）：SSAO 总开关与采样参数。
//! 控件就地写 [`SsaoSettings`]，`draw_frame` 每帧照资源准备 ④.6 段；BRP `ssao_set`
//! 写同一份。
//!
//! 关 = 不录 SSAO 段、合成绑 1×1 白图，画面与未接 SSAO 的基线逐字节一致。
//! AO 只乘环境项（IBL 漫反射 + 常量 ambient），不乘直射、不乘 SCGI 替换项。

use crate::render::{
    FrameTrace, SegmentId, SsaoSettings, SSAO_STEPS_RANGE, SSAO_UI_BIAS_RANGE,
    SSAO_UI_INTENSITY_RANGE, SSAO_UI_RADIUS_RANGE,
};

/// SSAO 页的一次构建输入。
pub(in crate::overlay) struct SsaoPage<'a> {
    pub(in crate::overlay) ssao: &'a mut SsaoSettings,
    pub(in crate::overlay) trace: &'a FrameTrace,
}

impl SsaoPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self { ssao, trace } = self;
        let status = trace.status(SegmentId::Ssao);
        ui.horizontal(|ui| {
            ui.strong("本帧状态");
            ui.monospace(status.state.label());
        });
        ui.monospace("BRP: ash_renderer/ssao_set / ssao_stats");
        ui.small("关 = 不录 SSAO 段、合成绑 1×1 白图，画面与 10.1 逐字节一致。");
        ui.separator();
        ui.checkbox(&mut ssao.enabled, "屏幕空间环境光遮蔽（ssao_enabled）");
        ui.add_enabled_ui(ssao.enabled, |ui| {
            ui.add(
                egui::Slider::new(&mut ssao.radius_m, SSAO_UI_RADIUS_RANGE)
                    .text("采样半径（米）")
                    .fixed_decimals(2),
            );
            ui.add(
                egui::Slider::new(&mut ssao.bias, SSAO_UI_BIAS_RANGE)
                    .text("深度偏置（米）")
                    .fixed_decimals(3),
            );
            ui.add(
                egui::Slider::new(&mut ssao.intensity, SSAO_UI_INTENSITY_RANGE)
                    .text("强度")
                    .fixed_decimals(2),
            );
            ui.add(
                egui::Slider::new(&mut ssao.steps, SSAO_STEPS_RANGE)
                    .text("每方向步数")
                    .fixed_decimals(0),
            );
            ui.checkbox(&mut ssao.full_res, "全分辨率（诊断，跳过上采样）");
            ui.checkbox(&mut ssao.freeze_rotation, "冻结旋转核（诊断）");
            ui.small("默认 steps=3 是 release 实测预算（p50 0.279 ms）；调到 4 会超 0.3 ms。");
        });
    }
}
