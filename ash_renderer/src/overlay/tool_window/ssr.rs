//! 屏幕空间反射页：开关、步进与命中判据、时域重投影、反射分辨率，
//! 控件就地写 [`ReflectionSettings`]。`draw_frame` 每帧读同一份资源，改参下一帧生效；
//! BRP `ssr_set` / `ssr_stats` 读写同一份，面板手动调与 AI 调参互不冲突。
//!
//! 语义提示：关档三段全跳（零命令零屏障），画面回到纯 IBL；改分辨率会重建反射
//! 目标并清空时域历史，下一帧从本帧结果重新累积。

use crate::render::ReflectionSettings;

/// SSR 页的一次构建输入（控件就地写资源）。
pub(in crate::overlay) struct SsrPage<'a> {
    pub(in crate::overlay) reflection: &'a mut ReflectionSettings,
}

impl SsrPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self { reflection } = self;
        ui.checkbox(&mut reflection.enabled, "屏幕空间反射（ssr_enabled）");
        ui.monospace("BRP: ash_renderer/ssr_set / ssr_stats");
        ui.small("关 = 三段全跳（零命令零屏障），画面与纯 IBL 逐像素一致。");
        ui.small("只在 Lambert 视图生效：调试视图（1–12）整段跳过。");

        ui.add_enabled_ui(reflection.enabled, |ui| {
            ui.separator();
            ui.strong("能量与门控");
            ui.add(
                egui::Slider::new(&mut reflection.intensity, 0.0..=2.0)
                    .text("强度")
                    .fixed_decimals(2),
            );
            ui.add(
                egui::Slider::new(&mut reflection.roughness_cutoff, 0.0..=1.0)
                    .text("粗糙度门控")
                    .fixed_decimals(2),
            );
            ui.add(
                egui::Slider::new(&mut reflection.edge_fade, 0.0..=0.5)
                    .text("边缘淡出（屏幕比例）")
                    .fixed_decimals(2),
            );
            ui.small("强度乘进合成权重；粗糙度超过门控的像素直接走 IBL。");

            ui.separator();
            ui.strong("步进");
            ui.add(
                egui::Slider::new(&mut reflection.steps, 8..=256)
                    .text("步进次数")
                    .fixed_decimals(0),
            );
            ui.add(
                egui::Slider::new(&mut reflection.max_distance_m, 1.0..=50.0)
                    .text("最大距离（米）")
                    .fixed_decimals(1),
            );
            ui.add(
                egui::Slider::new(&mut reflection.thickness_m, 0.02..=1.0)
                    .text("厚度容差（米）")
                    .fixed_decimals(2),
            );
            ui.small("命中 = NDC 深度变号，再用世界尺度复核距离 ≤ 厚度容差；");
            ui.small("未命中回退 IBL，命中天空按反射方向解析求天空。");

            ui.separator();
            ui.strong("时域重投影");
            ui.checkbox(&mut reflection.temporal, "时域累积（history reprojection）");
            ui.add_enabled(
                reflection.temporal,
                egui::Slider::new(&mut reflection.temporal_weight, 0.0..=0.995)
                    .text("历史权重")
                    .fixed_decimals(3),
            );
            ui.small("0 = 关闭时域（逐帧抖动直接出图）；0.9–0.995 越大越稳、越易残留。");
            ui.small("历史按「本像素看到的地面点」用上一帧 view_proj 重投影，校验视距差。");

            ui.separator();
            ui.strong("反射分辨率");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut reflection.scale, 1, "全分辨率");
                ui.selectable_value(&mut reflection.scale, 2, "半分辨率（默认）");
                ui.selectable_value(&mut reflection.scale, 4, "1/4 分辨率");
            });
            ui.small("scale = 分辨率除数；改动会重建反射目标并清空历史，下一帧重新累积。");
            ui.small("全分辨率实测画质提升有限（管线本身无 AA），成本却涨在合成；默认半分辨率。");
        });

        ui.separator();
        ui.small("命中色替换该像素原本的 IBL 高光；透明层不参与。");
    }
}
