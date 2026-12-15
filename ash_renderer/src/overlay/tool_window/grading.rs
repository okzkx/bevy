//! 显示域校色页的控件分组：手动调色 / TOD 两页签 + 自动白平衡。
//!
//! 页面骨架与父子关系在 [`super::color_scope::ColorPage`]：总开关 → 页签 → 子项；
//! 本模块只画当前页签的控件与自动白平衡。参数只改资源，滑杆边界全取自 [`POST_PARAM_RANGES`]。

use crate::render::post_config::GRADING_PRESETS;
use crate::render::{AutoWbState, ColorGradingSettings, TodGradeState, POST_PARAM_RANGES};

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

    let ranges = &POST_PARAM_RANGES;
    ui.add(
        egui::Slider::new(
            &mut settings.temperature_k,
            ranges.manual_temperature_k_ui.clone(),
        )
        .text("色温偏移 K")
        .fixed_decimals(0),
    );
    ui.add(
        egui::Slider::new(&mut settings.tint, ranges.tint.clone())
            .text("绿-品红")
            .fixed_decimals(2),
    );
    ui.add(
        egui::Slider::new(&mut settings.contrast, ranges.contrast_ui.clone())
            .text("对比")
            .fixed_decimals(2),
    );
    ui.add(
        egui::Slider::new(
            &mut settings.contrast_pivot,
            ranges.contrast_pivot_ui.clone(),
        )
        .text("支点")
        .fixed_decimals(2),
    );
    ui.add(
        egui::Slider::new(&mut settings.saturation, ranges.saturation_ui.clone())
            .text("饱和")
            .fixed_decimals(2),
    );
    ui.add(
        egui::Slider::new(&mut settings.ev_offset, ranges.ev_offset_ui.clone())
            .text("曝光偏移 EV（线性域 2^EV）")
            .fixed_decimals(2),
    );

    egui::CollapsingHeader::new("Lift / Gamma / Gain")
        .default_open(false)
        .show(ui, |ui| {
            for (name, arr, range) in [
                ("Lift", &mut settings.lift, ranges.lift_ui.clone()),
                ("Gamma", &mut settings.gamma, ranges.gamma_ui.clone()),
                ("Gain", &mut settings.gain, ranges.gain_ui.clone()),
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
    let ranges = &POST_PARAM_RANGES;
    egui::CollapsingHeader::new("关键帧（仰角升序，绝对色温 K，区间外夹端点）")
        .default_open(false)
        .show(ui, |ui| {
            let len = settings.tod.keyframes.len();
            for i in 0..len {
                let min_elev = if i == 0 {
                    *ranges.tod_elevation_deg.start()
                } else {
                    settings.tod.keyframes[i - 1].elevation_deg
                };
                let max_elev = if i + 1 == len {
                    *ranges.tod_elevation_deg.end()
                } else {
                    settings.tod.keyframes[i + 1].elevation_deg
                };
                let k = &mut settings.tod.keyframes[i];
                ui.horizontal(|ui| {
                    ui.label(format!("{i}."));
                    ui.add(
                        egui::Slider::new(&mut k.elevation_deg, min_elev..=max_elev)
                            .text("仰角°")
                            .fixed_decimals(0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Slider::new(&mut k.temperature_k, ranges.tod_temperature_k.clone())
                            .text("绝对色温 K")
                            .fixed_decimals(0),
                    );
                    ui.add(
                        egui::Slider::new(&mut k.ev, ranges.tod_ev_ui.clone())
                            .text("EV")
                            .fixed_decimals(2),
                    );
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Slider::new(&mut k.contrast, ranges.tod_contrast_ui.clone())
                            .text("对比")
                            .fixed_decimals(2),
                    );
                    ui.add(
                        egui::Slider::new(&mut k.saturation, ranges.tod_saturation_ui.clone())
                            .text("饱和")
                            .fixed_decimals(2),
                    );
                });
            }
        });
}

/// 自动白平衡（挂在 ① 采样下）。父级依赖 ① 颜色校验采样与 ④ 校色总开关：
/// `ready == false` 时复选框不可勾、参数与增益读数隐藏，`disabled_hint` 说明原因。
pub(in crate::overlay) fn show_auto_wb(
    ui: &mut egui::Ui,
    settings: &mut ColorGradingSettings,
    auto_wb: &AutoWbState,
    ready: bool,
    disabled_hint: &str,
) {
    ui.add_enabled(
        ready,
        egui::Checkbox::new(
            &mut settings.auto_wb.enabled,
            "自动白平衡（读颜色校验 CbCr）",
        ),
    );
    if !ready {
        ui.weak(disabled_hint);
        return;
    }
    ui.weak("只校色度、不校亮度；增益按上一帧 CbCr 估计做时域逼近。");
    ui.weak("画面已接近中性时 CbCr 均值≈0、增益≈1，开关变化本来就很小。");
    let ranges = &POST_PARAM_RANGES;
    egui::Grid::new("auto_wb_grid")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("强度");
            ui.add(
                egui::Slider::new(
                    &mut settings.auto_wb.strength,
                    ranges.auto_wb_strength.clone(),
                )
                .fixed_decimals(2),
            );
            ui.end_row();
            ui.label("增益限幅");
            ui.add(
                egui::Slider::new(
                    &mut settings.auto_wb.limit,
                    ranges.auto_wb_limit_ui.clone(),
                )
                .fixed_decimals(3),
            );
            ui.end_row();
            ui.label("时域速率 1/s");
            ui.add(
                egui::Slider::new(&mut settings.auto_wb.rate, ranges.auto_wb_rate_ui.clone())
                    .fixed_decimals(2),
            );
            ui.end_row();
            ui.label("氛围门控 低/高仰角");
            ui.horizontal(|ui| {
                let low_resp = ui.add(
                    egui::Slider::new(
                        &mut settings.auto_wb.mood_gate_low_deg,
                        ranges.auto_wb_mood_low_ui.clone(),
                    )
                    .fixed_decimals(0),
                );
                let high_resp = ui.add(
                    egui::Slider::new(
                        &mut settings.auto_wb.mood_gate_high_deg,
                        ranges.auto_wb_mood_high_ui.clone(),
                    )
                    .fixed_decimals(0),
                );
                if settings.auto_wb.mood_gate_low_deg > settings.auto_wb.mood_gate_high_deg {
                    if low_resp.changed() {
                        settings.auto_wb.mood_gate_high_deg = settings.auto_wb.mood_gate_low_deg;
                    } else if high_resp.changed() {
                        settings.auto_wb.mood_gate_low_deg = settings.auto_wb.mood_gate_high_deg;
                    } else {
                        settings.auto_wb.mood_gate_high_deg = settings.auto_wb.mood_gate_low_deg;
                    }
                }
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
