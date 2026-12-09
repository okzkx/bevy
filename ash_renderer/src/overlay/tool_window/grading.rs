//! 显示域校色页（11.9）：白平衡 / 对比 / 饱和 / LGG / 曝光偏移 + TOD + 自动白平衡。
//!
//! 与 BRP `color_grading_*`、`tod_grade_*`、`auto_wb_get` 写同一份
//! [`ColorGradingSettings`]，面板不做任何旁路换算（判定线：面板与 BRP 等价）。
//! 参数只改资源；GPU 侧由下一帧 `write_slot_ubos` 落盘。

use crate::render::{
    find_grading_preset, AutoWbState, ColorGradingSettings, TodGradeState, GRADING_PRESETS,
};

/// 颜色页底部的校色区段。
pub(in crate::overlay) struct GradingSection<'a> {
    /// 校色设置（面板直写；BRP 同源）。
    pub(in crate::overlay) settings: &'a mut ColorGradingSettings,
    /// TOD 当前插值结果（只读）。
    pub(in crate::overlay) tod: &'a TodGradeState,
    /// 自动白平衡现状（只读）。
    pub(in crate::overlay) auto_wb: &'a AutoWbState,
}

impl GradingSection<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self {
            settings,
            tod,
            auto_wb,
        } = self;
        ui.heading("显示域校色");
        ui.weak(
            "曲线之后、写 LDR 之前：白平衡 → 对比 → 饱和 → LGG。默认开；总开关关时画面与基线逐位一致。",
        );
        ui.checkbox(&mut settings.enabled, "开启校色（显示域）");
        ui.add(
            egui::Slider::new(&mut settings.strength, 0.0..=1.0)
                .text("强度")
                .fixed_decimals(2),
        );

        // 预设：选中即整体写入（含关闭/打开开关与 TOD 关闭语义）
        let current = GRADING_PRESETS
            .iter()
            .find(|p| {
                (p.temperature_k - settings.temperature_k).abs() < 1e-3
                    && (p.tint - settings.tint).abs() < 1e-4
                    && (p.contrast - settings.contrast).abs() < 1e-4
                    && (p.saturation - settings.saturation).abs() < 1e-4
                    && p.gain == settings.gain
                    && p.lift == settings.lift
                    && p.gamma == settings.gamma
            })
            .map_or("手调", |p| p.name);
        let mut chosen = None;
        egui::ComboBox::from_label("预设")
            .selected_text(current)
            .show_ui(ui, |ui| {
                for p in GRADING_PRESETS {
                    if ui.selectable_label(current == p.name, p.label).clicked() {
                        chosen = Some(p);
                    }
                }
            });
        if let Some(p) = chosen {
            p.apply(settings);
        }

        // 手调四项与 TOD 抢方向盘：TOD 开启时由关键帧接管；用户一旦拖动，
        // 自动关闭 TOD，让手调立即生效（否则会出现“拖了没反应”的困惑）。
        let mut manual_touched = false;
        manual_touched |= ui
            .add(
                egui::Slider::new(&mut settings.temperature_k, -2000.0..=2000.0)
                    .text("色温偏移 K")
                    .fixed_decimals(0),
            )
            .changed();
        ui.add(
            egui::Slider::new(&mut settings.tint, -1.0..=1.0)
                .text("绿-品红")
                .fixed_decimals(2),
        );
        manual_touched |= ui
            .add(
                egui::Slider::new(&mut settings.contrast, 0.5..=2.0)
                    .text("对比")
                    .fixed_decimals(2),
            )
            .changed();
        ui.add(
            egui::Slider::new(&mut settings.contrast_pivot, 0.2..=0.8)
                .text("支点")
                .fixed_decimals(2),
        );
        manual_touched |= ui
            .add(
                egui::Slider::new(&mut settings.saturation, 0.0..=2.0)
                    .text("饱和")
                    .fixed_decimals(2),
            )
            .changed();
        manual_touched |= ui
            .add(
                egui::Slider::new(&mut settings.ev_offset, -4.0..=4.0)
                    .text("曝光偏移 EV（线性域 2^EV）")
                    .fixed_decimals(2),
            )
            .changed();
        if manual_touched {
            settings.take_manual_control();
        }
        ui.weak(
            "TOD 开启时接管色温 / EV / 对比 / 饱和；拖动这四项会自动关闭 TOD，让手调立即生效。",
        );

        egui::CollapsingHeader::new("Lift / Gamma / Gain")
            .default_open(false)
            .show(ui, |ui| {
                for (name, arr, range) in [
                    ("Lift", &mut settings.lift, -0.2..=0.2),
                    ("Gamma", &mut settings.gamma, 0.5..=2.5),
                    ("Gain", &mut settings.gain, 0.5..=2.5),
                ] {
                    ui.label(name);
                    ui.horizontal(|ui| {
                        for (i, ch) in ["R", "G", "B"].iter().enumerate() {
                            ui.add(
                                egui::Slider::new(&mut arr[i], range.clone())
                                    .text(*ch)
                                    .fixed_decimals(3),
                            );
                        }
                    });
                }
            });

        ui.separator();
        ui.checkbox(&mut settings.tod.enabled, "TOD 按太阳仰角校色");
        ui.monospace(format!(
            "仰角 {:.1}°  →  色温 {:.0}K / EV {:+.2} / 对比 {:.2} / 饱和 {:.2}",
            tod.elevation_deg,
            tod.output.temperature_k,
            tod.output.ev,
            tod.output.contrast,
            tod.output.saturation
        ));
        egui::CollapsingHeader::new("关键帧（仰角升序，区间外夹端点）")
            .default_open(false)
            .show(ui, |ui| {
                for (i, k) in settings.tod.keyframes.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("{i}."));
                        ui.add(
                            egui::Slider::new(&mut k.elevation_deg, -10.0..=90.0)
                                .text("仰角°")
                                .fixed_decimals(0),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Slider::new(&mut k.temperature_k, -2000.0..=2000.0)
                                .text("K")
                                .fixed_decimals(0),
                        );
                        ui.add(
                            egui::Slider::new(&mut k.ev, -4.0..=4.0)
                                .text("EV")
                                .fixed_decimals(2),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Slider::new(&mut k.contrast, 0.5..=2.0)
                                .text("对比")
                                .fixed_decimals(2),
                        );
                        ui.add(
                            egui::Slider::new(&mut k.saturation, 0.0..=2.0)
                                .text("饱和")
                                .fixed_decimals(2),
                        );
                    });
                }
            });
        if settings.tod.enabled {
            ui.weak("TOD 生效时由关键帧接管色温 / EV / 对比 / 饱和（上方手调项不再参与）。");
        }

        ui.separator();
        ui.checkbox(
            &mut settings.auto_wb.enabled,
            "自动白平衡（读颜色校验 CbCr）",
        );
        ui.weak("需要 9.9 颜色校验采样；开启本项时会自动带开采样。只校色度、不校亮度。");
        egui::Grid::new("auto_wb_grid")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("强度");
                ui.add(
                    egui::Slider::new(&mut settings.auto_wb.strength, 0.0..=1.0).fixed_decimals(2),
                );
                ui.end_row();
                ui.label("增益限幅");
                ui.add(egui::Slider::new(&mut settings.auto_wb.limit, 0.0..=0.3).fixed_decimals(3));
                ui.end_row();
                ui.label("时域速率 1/s");
                ui.add(egui::Slider::new(&mut settings.auto_wb.rate, 0.05..=8.0).fixed_decimals(2));
                ui.end_row();
                ui.label("氛围门控 低/高仰角");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Slider::new(&mut settings.auto_wb.mood_gate_low_deg, 0.0..=60.0)
                            .fixed_decimals(0),
                    );
                    ui.add(
                        egui::Slider::new(&mut settings.auto_wb.mood_gate_high_deg, 10.0..=90.0)
                            .fixed_decimals(0),
                    );
                });
                ui.end_row();
            });
        ui.monospace(format!(
            "当前增益 R {:.3} G {:.3} B {:.3}；CbCr 均值 ({:+.4}, {:+.4}){}",
            auto_wb.gain[0],
            auto_wb.gain[1],
            auto_wb.gain[2],
            auto_wb.mean_cb,
            auto_wb.mean_cr,
            if auto_wb.primed {
                "；已起振"
            } else {
                "；未测光"
            }
        ));
        let _ = find_grading_preset; // 供脚本/测试用；面板用预设数组
    }
}
