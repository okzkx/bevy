//! 颜色校验页：父开关组织（采样 / 曝光 / 曲线 / 显示域校色 / 读数）与共享 tonemap 控件。
//!
//! 本页纯只读消费 `Last` 阶段刷新的 [`ColorScopeReader`] 快照，不在 `Update` 触发同步 GPU 回读。

mod grading;
mod scope_plots;

use crate::render::post_config::{ColorScopeDomain, ExposureMode, TonemapCurve};
use crate::render::{
    AutoWbState, BloomSettings, ColorGradingSettings, ColorScopeReader, ColorScopeSettings,
    ExposureSettings, PostGpu, RenderMode, TodGradeState, POST_PARAM_RANGES,
};

use scope_plots::{
    domain_block, CBCR_EDGE, ERROR_COLOR, G_COLOR, WARN_COLOR,
};

pub(in crate::overlay) use scope_plots::ColorPageState;

/// 共享 tonemap 曲线控件（`ColorPage` 与 `PostPage` 共用同一份实现与 [`POST_PARAM_RANGES`] 边界）。
pub(in crate::overlay) fn show_tonemap_controls(
    ui: &mut egui::Ui,
    bloom: &mut BloomSettings,
    checkbox_label: &str,
) {
    let ranges = &POST_PARAM_RANGES;
    ui.checkbox(&mut bloom.tonemap, checkbox_label);
    if bloom.tonemap {
        ui.horizontal(|ui| {
            ui.label("曲线");
            ui.radio_value(&mut bloom.curve, TonemapCurve::Narkowicz, "Narkowicz");
            ui.radio_value(
                &mut bloom.curve,
                TonemapCurve::FilamentAces,
                "Filament ACES",
            );
        });
        if bloom.curve == TonemapCurve::FilamentAces {
            ui.add(
                egui::Slider::new(&mut bloom.gain, ranges.bloom_gain_ui.clone())
                    .logarithmic(true)
                    .text("ACES 亮度增益")
                    .fixed_decimals(2),
            );
        }
        ui.add(
            egui::Slider::new(&mut bloom.tonemap_strength, ranges.tonemap_strength.clone())
                .text("曲线混合强度")
                .fixed_decimals(3),
        )
        .on_hover_text(
            "曲线末端 mix：0 = 曝光后线性钳位（灰平、保留高光层次），1 = 完整曲线；\
             BRP: bloom_set {tonemap_strength}",
        );
    }
}

/// 颜色校验页的一次构建输入（纯只读消费 `Last` 阶段刷新好的 [`ColorScopeReader`]）。
pub(in crate::overlay) struct ColorPage<'a> {
    pub(in crate::overlay) settings: &'a mut ColorScopeSettings,
    pub(in crate::overlay) reader: &'a ColorScopeReader,
    pub(in crate::overlay) post_gpu: Option<&'a PostGpu>,
    pub(in crate::overlay) bloom: &'a mut BloomSettings,
    pub(in crate::overlay) exposure: &'a mut ExposureSettings,
    pub(in crate::overlay) grading: &'a mut ColorGradingSettings,
    pub(in crate::overlay) tod: &'a TodGradeState,
    pub(in crate::overlay) auto_wb: &'a AutoWbState,
    pub(in crate::overlay) mode: RenderMode,
    pub(in crate::overlay) state: &'a mut ColorPageState,
}

impl ColorPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        ui.set_max_height(f32::INFINITY);
        let Self {
            settings,
            reader,
            post_gpu,
            bloom,
            exposure,
            mode,
            state,
            grading,
            tod,
            auto_wb,
        } = self;
        let chain_active = mode == RenderMode::Lambert && bloom.tonemap;
        let mut sample_once = false;
        let mut sampling_turned_off = false;

        ui.weak("页面按父开关组织：① 采样门控自动白平衡与读数（读数收在 ① 的折叠项里）；③ 曲线门控 C 域；④ 校色内手动 / TOD 二选一。");

        // ── ① 采样（父开关：门控读数与自动白平衡） ──
        ui.add_space(2.0);
        ui.strong("① 颜色校验采样（父开关）");
        ui.horizontal(|ui| {
            let resp = ui.checkbox(&mut settings.enabled, "颜色校验采样");
            if resp.changed() && !settings.enabled {
                sampling_turned_off = true;
            }
            sample_once = ui
                .add_enabled(!settings.enabled, egui::Button::new("单帧采样"))
                .on_hover_text(
                    "只录一帧（不动总开关），录完自动复位；BRP 的 color_scope_set {once:true} 同义",
                )
                .clicked();
            ui.weak(if settings.enabled {
                "（8 Hz 回读；关掉零 dispatch、零回读）"
            } else if settings.once {
                "（单帧采样请求已排队）"
            } else {
                "（关闭）"
            });
        });
        if sample_once {
            settings.once = true;
        }
        if sampling_turned_off {
            grading.auto_wb.enabled = false;
        }
        ui.indent("sampling_note", |ui| {
            if !settings.enabled {
                ui.weak("关：直方图与自动白平衡不可用；单帧采样仍可展示最近一次抓拍快照。");
            } else if !chain_active {
                ui.colored_label(
                    WARN_COLOR,
                    "采样已开，但 tonemap 链未启用（当前非 Lambert 或 tone mapping 关）：本帧不 dispatch，读数与自动白平衡为空。",
                );
            } else {
                ui.weak("开：读数与自动白平衡可用（约 125 ms 出首帧快照）。");
            }
        });
        ui.monospace("BRP: ash_renderer/color_scope_get");
        ui.separator();
        ui.label("自动白平衡（依赖本项采样）");
        ui.indent("auto_wb", |ui| {
            let ready = settings.enabled && chain_active && grading.enabled;
            let hint = if !grading.enabled {
                "校色总开关关闭：打开 ④ 开启校色后才参与画面。"
            } else if !settings.enabled {
                "依赖 ① 颜色校验采样（CbCr 直方图）；开启采样后才可勾选。"
            } else {
                "采样或 tonemap 链当前不可用：本项暂停并保持上次增益。"
            };
            grading::show_auto_wb(ui, grading, auto_wb, ready, hint);
        });

        // ── 读数（依赖 ① 采样或单帧抓拍） ──
        egui::CollapsingHeader::new("读数：A/B/C 域直方图与 CbCr 散布")
            .default_open(true)
            .show(ui, |ui| {
                ui.weak(
                    "A 域 = 原始 HDR（未 Bloom、未乘曝光）；\
                     B 域 = 曲线输入（Bloom×强度 + 曝光 + 校色 EV 之后）；\
                     C 域 = 曲线写进 LDR 后的 sRGB 值（tone mapping 关时没有 C）。",
                );
                if let Some(err) = reader.last_error() {
                    ui.colored_label(ERROR_COLOR, format!("bins 回读失败：{err}"));
                }
                if settings.enabled {
                    if !chain_active {
                        ui.weak("链未启用：采样不运行，无读数。");
                    } else {
                        show_readings(ui, reader, post_gpu, state);
                    }
                } else if reader.snapshot().is_some() {
                    ui.weak("当前展示最近一次单帧抓拍快照（持续采样关闭，零后台回读）。");
                    show_readings(ui, reader, post_gpu, state);
                } else {
                    ui.weak("开启 ① 颜色校验采样或点击「单帧采样」后，这里显示 A/B/C 域直方图与 CbCr 散布。");
                }
            });

        // ── ② 曝光（自动眼适应） ──
        let ranges = &POST_PARAM_RANGES;
        ui.separator();
        ui.strong("② 曝光（自动眼适应）");
        ui.horizontal(|ui| {
            ui.radio_value(&mut exposure.mode, ExposureMode::Auto, "自动");
            ui.radio_value(&mut exposure.mode, ExposureMode::Manual, "手动（旁路）");
        });
        if exposure.mode == ExposureMode::Auto {
            if !chain_active {
                ui.colored_label(
                    WARN_COLOR,
                    "链未启用时 tonemap 不消费曝光倍数，自动眼适应仍在测光但不改变画面。",
                );
            }
            ui.add(
                egui::Slider::new(&mut exposure.key, ranges.exposure_key_ui.clone())
                    .logarithmic(true)
                    .text("目标中灰 key")
                    .fixed_decimals(4),
            );
            let min_resp = ui.add(
                egui::Slider::new(&mut exposure.min_scale, ranges.exposure_min_scale_ui.clone())
                    .text("倍数下限")
                    .fixed_decimals(2),
            );
            let max_resp = ui.add(
                egui::Slider::new(&mut exposure.max_scale, ranges.exposure_max_scale_ui.clone())
                    .text("倍数上限")
                    .fixed_decimals(2),
            );
            if exposure.min_scale > exposure.max_scale {
                if min_resp.changed() {
                    exposure.max_scale = exposure.min_scale;
                } else if max_resp.changed() {
                    exposure.min_scale = exposure.max_scale;
                } else {
                    exposure.max_scale = exposure.min_scale;
                }
            }
            ui.add(
                egui::Slider::new(&mut exposure.rate_brighten, ranges.exposure_rate_ui.clone())
                    .text("提亮速率 1/s")
                    .fixed_decimals(2),
            );
            ui.add(
                egui::Slider::new(&mut exposure.rate_darken, ranges.exposure_rate_ui.clone())
                    .text("压暗速率 1/s")
                    .fixed_decimals(2),
            );
        }

        // ── ③ 曲线（与 PostPage 共用同一控件） ──
        ui.separator();
        ui.strong("③ tone mapping 曲线");
        show_tonemap_controls(ui, bloom, "tone mapping（关 = present 直出 HDR）");
        if !bloom.tonemap {
            ui.weak("关：present 直出 HDR；采样 pass 不 dispatch，C 域无数据。");
        }

        // ── ④ 显示域校色（父开关 → 手动/TOD 页签） ──
        ui.separator();
        ui.strong("④ 显示域校色");
        ui.weak("曲线之后、写 LDR 之前：白平衡 → 对比 → 饱和 → LGG。关时画面与基线逐位一致。");
        ui.checkbox(&mut grading.enabled, "开启校色（显示域）");
        if grading.enabled {
            ui.add(
                egui::Slider::new(&mut grading.strength, ranges.grading_strength.clone())
                    .text("强度")
                    .fixed_decimals(2),
            );
            ui.horizontal(|ui| {
                ui.label("模式");
                if ui
                    .selectable_label(!grading.tod.enabled, "手动调色")
                    .on_hover_text("手动四项轴；选中即关闭 TOD")
                    .clicked()
                {
                    grading.tod.enabled = false;
                }
                if ui
                    .selectable_label(grading.tod.enabled, "TOD 随仰角")
                    .on_hover_text("由太阳仰角关键帧接管色温 / EV / 对比 / 饱和")
                    .clicked()
                {
                    grading.tod.enabled = true;
                }
            });
            ui.indent("grading_mode", |ui| {
                if grading.tod.enabled {
                    grading::show_tod(ui, grading, tod);
                } else {
                    grading::show_manual(ui, grading);
                }
            });
        } else {
            ui.weak("关：手动 / TOD 全部隐藏，不参与显示链。");
        }
    }
}

fn show_readings(
    ui: &mut egui::Ui,
    reader: &ColorScopeReader,
    post_gpu: Option<&PostGpu>,
    state: &mut ColorPageState,
) {
    let Some(snapshot) = reader.snapshot() else {
        ui.weak("还没有 bins 快照（打开采样后约 125 ms 出现）");
        return;
    };
    ui.monospace("轴：A/B −16…+8 EV（0.09375 EV/bin）· C 0…1 sRGB（1/256 per bin）");
    show_snapshot_header(ui, snapshot, post_gpu);
    if !snapshot.magic_ok() {
        ui.colored_label(ERROR_COLOR, "bins 头 magic 不符：本槽还没被采样过");
        return;
    }

    ui.separator();
    domain_block(
        ui,
        snapshot,
        ColorScopeDomain::A,
        "A 域：原始 HDR（present 采样点，未加 Bloom、未乘曝光）",
    );
    ui.separator();
    domain_block(
        ui,
        snapshot,
        ColorScopeDomain::B,
        "B 域：曲线输入色（Bloom×强度 + 曝光后，与 present 同式）",
    );
    if let (Some(mean), Some(expected)) = (
        snapshot.mean_log2(ColorScopeDomain::B),
        snapshot.expected_b_mean(),
    ) {
        let delta = mean - expected;
        let color = if delta.abs() <= 0.15 {
            G_COLOR
        } else {
            WARN_COLOR
        };
        ui.colored_label(
            color,
            format!(
                "B 域均值 {mean:+.2} EV · 期望（avg_log2+log2 scale）{expected:+.2} EV · 差 {delta:+.2} EV"
            ),
        );
    }
    ui.separator();
    domain_block(
        ui,
        snapshot,
        ColorScopeDomain::C,
        "C 域：tonemap 输出 LDR（sRGB 编码轴；线性钳位在 0/1 的样本另行计数）",
    );

    ui.separator();
    ui.strong("C 域 CbCr 散布（64×64，行 Cr、列 Cb）");
    if let Some(texture) = state.cbcr_texture(ui.ctx(), snapshot) {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(CBCR_EDGE, CBCR_EDGE), egui::Sense::hover());
        ui.painter().image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        ui.monospace("色块 = 该 CbCr 的可显示色，亮度按 log(1+样本数)");
    } else {
        ui.weak("还没有 C 域样本");
    }
}

fn show_snapshot_header(
    ui: &mut egui::Ui,
    snapshot: &crate::render::post_config::ColorScopeSnapshot,
    post_gpu: Option<&PostGpu>,
) {
    let (width, height) = snapshot.extent();
    ui.monospace(format!(
        "采样 {width}×{height} · bins 帧 {} · {} 项",
        snapshot.frame_index(),
        snapshot.bins.len()
    ));
    let ev = snapshot.exposure_state();
    ui.monospace(format!(
        "曝光快照：adapted {:.2} EV · scale {:.3} · 测光 avg {:.2} EV",
        ev[0], ev[1], ev[2]
    ));
    if let Some(post_gpu) = post_gpu {
        let age = post_gpu
            .color_scope_frame_index()
            .wrapping_sub(snapshot.frame_index());
        let color = if age <= 2 { G_COLOR } else { WARN_COLOR };
        ui.colored_label(color, format!("frame_age {age} 帧（0 = 本帧刚写）"));
    }
}
