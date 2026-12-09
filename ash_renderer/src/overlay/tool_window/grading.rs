//! 显示域校色页的控件分组（11.9）：手动调色 / TOD 两页签 + 自动白平衡。
//!
//! 页面骨架与父子关系在 [`super::color_scope::ColorPage`]：总开关 → 页签 → 子项；
//! 本模块只画当前页签的控件与自动白平衡。参数只改资源，GPU 侧由下一帧
//! `write_slot_ubos` 落盘（判定线：面板与 BRP `color_grading_*` 等价）。

use crate::render::{AutoWbState, ColorGradingSettings, TodGradeState, GRADING_PRESETS};

/// 「手动调色」页签：预设 + 四项轴 + LGG。
///
/// TOD 页签下不再渲染这些控件，二者互斥；切回本页签即 `tod.enabled = false`。
pub(in crate::overlay) fn show_manual(ui: &mut egui::Ui, settings: &mut ColorGradingSettings) {
    // 预设：选中即整体写入（含开关与 TOD 语义）。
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

    ui.add(
        egui::Slider::new(&mut settings.temperature_k, -2000.0..=2000.0)
            .text("色温偏移 K")
            .fixed_decimals(0),
    );
    ui.add(
        egui::Slider::new(&mut settings.tint, -1.0..=1.0)
            .text("绿-品红")
            .fixed_decimals(2),
    );
    ui.add(
        egui::Slider::new(&mut settings.contrast, 0.5..=2.0)
            .text("对比")
            .fixed_decimals(2),
    );
    ui.add(
        egui::Slider::new(&mut settings.contrast_pivot, 0.2..=0.8)
            .text("支点")
            .fixed_decimals(2),
    );
    ui.add(
        egui::Slider::new(&mut settings.saturation, 0.0..=2.0)
            .text("饱和")
            .fixed_decimals(2),
    );
    ui.add(
        egui::Slider::new(&mut settings.ev_offset, -4.0..=4.0)
            .text("曝光偏移 EV（线性域 2^EV）")
            .fixed_decimals(2),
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
}

/// 「TOD 随仰角」页签：只读插值读数 + 关键帧编辑。
pub(in crate::overlay) fn show_tod(
    ui: &mut egui::Ui,
    settings: &mut ColorGradingSettings,
    tod: &TodGradeState,
) {
    ui.monospace(format!(
        "仰角 {:.1}°  →  色温 {:.0}K / EV {:+.2} / 对比 {:.2} / 饱和 {:.2}",
        tod.elevation_deg,
        tod.output.temperature_k,
        tod.output.ev,
        tod.output.contrast,
        tod.output.saturation
    ));
    ui.weak("本页签内色温 / EV / 对比 / 饱和由关键帧插值接管；切回「手动调色」才恢复手调。");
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
}

/// 自动白平衡（校色的子项）。父级依赖 ① 颜色校验采样：
/// `ready == false` 时复选框不可勾、参数与增益读数隐藏，只留依赖提示。
pub(in crate::overlay) fn show_auto_wb(
    ui: &mut egui::Ui,
    settings: &mut ColorGradingSettings,
    auto_wb: &AutoWbState,
    ready: bool,
) {
    ui.add_enabled(
        ready,
        egui::Checkbox::new(
            &mut settings.auto_wb.enabled,
            "自动白平衡（读颜色校验 CbCr）",
        ),
    );
    if !ready {
        ui.weak(if settings.auto_wb.enabled {
            "采样或 tonemap 链当前不可用：本项暂停并保持上次增益。"
        } else {
            "依赖 ① 颜色校验采样（CbCr 直方图）；开启采样后才可勾选。"
        });
        return;
    }
    ui.weak("只校色度、不校亮度；增益按上一帧 CbCr 估计做时域逼近。");
    egui::Grid::new("auto_wb_grid")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("强度");
            ui.add(egui::Slider::new(&mut settings.auto_wb.strength, 0.0..=1.0).fixed_decimals(2));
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
}
