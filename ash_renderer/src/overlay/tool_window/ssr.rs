//! 屏幕空间反射页：开关、步进与命中判据、时域重投影、反射分辨率，
//! 控件就地写 [`ReflectionSettings`]，滑杆边界全取自 [`SSR_PARAM_RANGES`] 唯一真源。

use crate::render::{ReflectionSettings, SSR_PARAM_RANGES};

/// SSR 页的一次构建输入（控件就地写资源）。
pub(in crate::overlay) struct SsrPage<'a> {
    pub(in crate::overlay) reflection: &'a mut ReflectionSettings,
}

impl SsrPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self { reflection } = self;
        let r = &SSR_PARAM_RANGES;
        ui.checkbox(&mut reflection.enabled, "屏幕空间反射（ssr_enabled）");
        ui.monospace("BRP: ash_renderer/ssr_set / ssr_stats");
        ui.small("关 = 三段全跳（零命令零屏障），画面与纯 IBL 逐像素一致。");
        ui.small("只在 Lambert 视图生效：其余调试视图整段跳过。");

        ui.add_enabled_ui(reflection.enabled, |ui| {
            ui.separator();
            ui.strong("能量与门控");
            ui.add(
                egui::Slider::new(&mut reflection.intensity, r.intensity_ui.clone())
                    .text("强度")
                    .fixed_decimals(2),
            );
            ui.add(
                egui::Slider::new(&mut reflection.roughness_cutoff, r.roughness_cutoff.clone())
                    .text("粗糙度门控")
                    .fixed_decimals(2),
            );
            ui.add(
                egui::Slider::new(&mut reflection.edge_fade, r.edge_fade_ui.clone())
                    .text("边缘淡出（屏幕比例）")
                    .fixed_decimals(2),
            );
            ui.small("强度乘进合成权重；粗糙度超过门控的像素直接走 IBL。");

            ui.separator();
            ui.strong("步进");
            ui.add(
                egui::Slider::new(&mut reflection.steps, r.steps_ui.clone())
                    .text("步进次数")
                    .fixed_decimals(0),
            );
            ui.add(
                egui::Slider::new(&mut reflection.max_distance_m, r.max_distance_ui.clone())
                    .text("最大距离（米）")
                    .fixed_decimals(1),
            );
            ui.add(
                egui::Slider::new(&mut reflection.thickness_m, r.thickness_ui.clone())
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
                egui::Slider::new(&mut reflection.temporal_weight, r.temporal_weight.clone())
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
            ui.small("默认半分辨率在画质与合成开销之间平衡。");
        });

        ui.separator();
        ui.small("命中色替换该像素原本的 IBL 高光；透明层不参与。");
    }
}
