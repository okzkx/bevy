//! 环境光照与全局光照（IBL + 表面缓存 SCGI）合并页：
//!
//! 合成阶段的环境漫反射在「远场天空探针（IBL）」与「表面缓存 SCGI」之间切换（Volume 外 /
//! 未命中像素由覆盖率 `a` 自动平滑回退 IBL 漫反射），环境高光始终由 IBL 预滤波 cubemap
//! 提供。因此将两套界面合并为同一面板，顶部提供三档全局光照方案一键切换：
//!
//! - **关闭环境光（常量 Ambient）**：`ibl.enabled = false, gi.enabled = false`
//! - **仅天空探针 IBL（SH-L2 / 16 桶）**：`ibl.enabled = true, gi.enabled = false`
//! - **表面缓存 GI（SCGI 漫反射 + IBL 高光/兜底）**：`ibl.enabled = true, gi.enabled = true, gi.estimation = true, gi.scgi = true`
//!
//! 下方分卡片整理「环境光照底座（IBL）」「表面缓存 GI 核心」「空间与时域滤波」「缓存维护与调试视图」。
//! 控件就地写 [`IblSettings`] 与 [`GiSettings`]；BRP `ibl_set` / `gi_set` 写同一份资源。

use crate::render::{
    FrameTrace, GiQuality, GiSettings, GiUiSnapshot, IblSettings, PerfLedger, SegmentId,
    TraceState, GI_PARAM_RANGES, IBL_MODE_PROBE16, IBL_MODE_SH_L2, IBL_PARAM_RANGES,
};

/// 视图号 → 名称（与 `gi_cell.wgsl` 的 `view_color` 编号一致）。
const VIEWS: &[(u32, &str)] = &[
    (0, "关（正常渲染，不画调试视图）"),
    (1, "覆盖（有 patch 绿 / 无 patch 红 / 出 Volume 蓝）"),
    (2, "级联"),
    (3, "方向桶"),
    (4, "rank"),
    (5, "心跳年龄"),
    (6, "池水位与失败计数"),
    (7, "位置偏离（离面距离 / 体素）"),
    (8, "cell 归属"),
    (9, "样本档与稀释（本帧谁在算）"),
    (10, "辐照度 E(n)"),
    (11, "方差（绿稳 / 红抖）"),
    (12, "更新次数（收敛程度）"),
    (13, "rank 分布（0 屏幕播种 / 1 bounce）"),
    (14, "屏幕辐照度（SCGI 求值 × 曝光）"),
    (15, "覆盖率 a（0 = IBL 兜底 / 1 = SCGI 接管）"),
    (16, "cell 分类（有效命中 / 缓存空洞 / 超出 Volume）"),
];

/// 形态名（0 覆盖图 / 1 覆盖图+方片 / 2 只方片）。
const FORMS: &[(u32, &str)] = &[(0, "覆盖图"), (1, "覆盖图 + 方片"), (2, "只方片")];

/// 顶部三档环境/全局光照方案。
#[derive(Clone, Copy, PartialEq, Eq)]
enum EnvGiScheme {
    /// 关闭 IBL 与 SCGI，回退常量 ambient。
    ConstantAmbient,
    /// 仅启用远场天空探针 IBL（漫反射 SH/16 桶 + 高光 cubemap）。
    IblOnly,
    /// 启用表面缓存 SCGI 接管漫反射，IBL 负责高光与 Volume 外兜底。
    SurfaceCacheGi,
}

/// 环境光与全局光照（IBL + SCGI）合并页的一次构建输入。
pub(in crate::overlay) struct GiPage<'a> {
    pub(in crate::overlay) ibl: &'a mut IblSettings,
    pub(in crate::overlay) gi: &'a mut GiSettings,
    pub(in crate::overlay) trace: &'a FrameTrace,
    pub(in crate::overlay) perf: &'a PerfLedger,
    pub(in crate::overlay) gi_snapshot: Option<GiUiSnapshot>,
}

impl GiPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self {
            ibl,
            gi,
            trace,
            perf,
            gi_snapshot,
        } = self;

        // —— 1. 顶部：本帧状态条 + 全局光照方案三选一
        Self::show_status_and_scheme(ui, ibl, gi, trace);
        ui.add_space(6.0);

        // —— 2. 运行期 5 段耗时与活跃池诊断条（与 BRP gi_stats 同源）
        Self::show_runtime_telemetry(ui, gi, perf, gi_snapshot);
        ui.add_space(6.0);

        // —— 3. 环境光照底座（IBL）卡片
        Self::show_ibl_card(ui, ibl, gi);
        ui.add_space(6.0);

        // —— 4. 表面缓存 GI（SCGI）卡片：合成融合 + 核心估计参数 + 空间/时域滤波
        Self::show_scgi_card(ui, ibl, gi);
        ui.add_space(6.0);

        // —— 5. 调试可视化与底层维护折叠区（默认收起，避免日常调参被 16 项调试视图淹没）
        Self::show_debug_and_maintenance(ui, gi);
    }

    fn current_scheme(ibl: &IblSettings, gi: &GiSettings) -> EnvGiScheme {
        if !ibl.enabled {
            EnvGiScheme::ConstantAmbient
        } else if gi.enabled && gi.scgi {
            EnvGiScheme::SurfaceCacheGi
        } else {
            EnvGiScheme::IblOnly
        }
    }

    fn apply_scheme(scheme: EnvGiScheme, ibl: &mut IblSettings, gi: &mut GiSettings) {
        match scheme {
            EnvGiScheme::ConstantAmbient => {
                ibl.enabled = false;
                gi.enabled = false;
            }
            EnvGiScheme::IblOnly => {
                ibl.enabled = true;
                gi.enabled = false;
            }
            EnvGiScheme::SurfaceCacheGi => {
                ibl.enabled = true;
                gi.enabled = true;
                gi.estimation = true;
                gi.scgi = true;
            }
        }
    }

    fn show_status_and_scheme(
        ui: &mut egui::Ui,
        ibl: &mut IblSettings,
        gi: &mut GiSettings,
        trace: &FrameTrace,
    ) {
        let ibl_st = trace.status(SegmentId::Ibl);
        let gi_st = trace.status(SegmentId::Scgi);

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("漫反射全局光方案");
                ui.separator();
                Self::badge(ui, "② IBL", ibl_st.state, ibl_st.ms);
                Self::badge(ui, "④.5 SCGI", gi_st.state, gi_st.ms);
            });
            ui.add_space(4.0);

            let current = Self::current_scheme(ibl, gi);
            let mut picked = current;
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(
                    &mut picked,
                    EnvGiScheme::ConstantAmbient,
                    "○ 关闭（常量 Ambient）",
                )
                .on_hover_text("关闭 IBL 与表面缓存 GI，环境项退回 albedo × ambient_color");
                ui.selectable_value(
                    &mut picked,
                    EnvGiScheme::IblOnly,
                    "◐ 仅天空探针 IBL（远场）",
                )
                .on_hover_text(
                    "开启天空探针 IBL（SH-L2 / 16 桶漫反射 + 预滤波高光），不跑 ④.5 表面缓存",
                );
                ui.selectable_value(
                    &mut picked,
                    EnvGiScheme::SurfaceCacheGi,
                    "● 表面缓存 GI（SCGI + IBL 高光/兜底）",
                )
                .on_hover_text(
                    "开启 ④.5 表面缓存多跳辐照度接管漫反射；IBL 提供高光反射与 Volume 外平滑兜底",
                );
            });
            if picked != current {
                Self::apply_scheme(picked, ibl, gi);
            }

            ui.add_space(2.0);
            ui.small(match Self::current_scheme(ibl, gi) {
                EnvGiScheme::ConstantAmbient => {
                    "当前：常量环境光兜底（IBL 与 SCGI 均已关闭；天空关闭时同样回退此档）。"
                }
                EnvGiScheme::IblOnly => {
                    "当前：远场天空探针 IBL 独立提供环境漫反射与高光，④.5 表面缓存整段跳过（0 开销）。"
                }
                EnvGiScheme::SurfaceCacheGi => {
                    "当前：SCGI 接管 Volume 内环境漫反射（含遮挡与多跳间接光），Volume 外与高光由 IBL 提供。"
                }
            });
            ui.monospace("BRP: ash_renderer/ibl_set · ibl_stats | ash_renderer/gi_set · gi_stats");
        });
    }

    fn show_runtime_telemetry(
        ui: &mut egui::Ui,
        gi: &GiSettings,
        perf: &PerfLedger,
        snapshot: Option<GiUiSnapshot>,
    ) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong("实时诊断读数（与 BRP gi_stats 同源）");
            if let Some(sample) = perf.latest() {
                ui.monospace(format!(
                    "GI GPU {:.3} ms  [prep {:.3} · est {:.3} · flt {:.3} · scr {:.3} · tlas {:.3}]",
                    sample.gpu_gi_ms,
                    sample.gpu_gi_world_prep_ms,
                    sample.gpu_gi_estimate_ms,
                    sample.gpu_gi_world_filter_ms,
                    sample.gpu_gi_screen_ms,
                    sample.gpu_gi_tlas_ms,
                ));
            } else {
                ui.small("等待首帧 GPU 计时样本…");
            }
            if let Some(s) = snapshot {
                let conv_pct = if s.active_checked > 0 {
                    s.converged_patches as f32 / s.active_checked as f32 * 100.0
                } else {
                    0.0
                };
                let bounce_total = s.bounce_hits + s.bounce_misses;
                let bounce_pct = if bounce_total > 0 {
                    s.bounce_hits as f32 / bounce_total as f32 * 100.0
                } else {
                    0.0
                };
                let gate_label = if !gi.enabled {
                    "关"
                } else if s.gate_frozen {
                    "静态冻结"
                } else {
                    "活跃轮转"
                };
                ui.monospace(format!(
                    "状态 {gate_label} · 活跃槽 {}/{} · 收敛 {:.1}% · 轮转 1/{} · 本帧估 {} 槽 / {} 射线",
                    s.active_patches,
                    s.capacity,
                    conv_pct,
                    gi.rotation_stride.max(1),
                    s.est_patches,
                    s.est_rays,
                ));
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(format!(
                        "多跳命中 {:.1}% ({}/{}) · 自发光三角 {}/{}",
                        bounce_pct,
                        s.bounce_hits,
                        bounce_total,
                        s.emissive_triangles,
                        s.emissive_capacity,
                    ));
                    if s.emissive_overflow {
                        ui.colored_label(
                            egui::Color32::from_rgb(235, 115, 95),
                            "⚠ 自发光表已满截断",
                        );
                    }
                });
            }
        });
    }

    fn show_ibl_card(ui: &mut egui::Ui, ibl: &mut IblSettings, gi: &GiSettings) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut ibl.enabled, "");
                ui.strong("环境光照底座（IBL · ② 段预滤波 & 探针）");
                if !ibl.enabled && gi.enabled {
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 175, 65),
                        "⚠ IBL 关闭时合成阶段不会注入 SCGI 漫反射",
                    );
                }
            });

            ui.add_enabled_ui(ibl.enabled, |ui| {
                ui.add(
                    egui::Slider::new(&mut ibl.intensity, IBL_PARAM_RANGES.intensity_ui.clone())
                        .text("环境光强度倍数（IBL & 天空入射锚点）")
                        .fixed_decimals(2),
                );
                ui.horizontal(|ui| {
                    ui.label("远场漫反射编码：");
                    ui.selectable_value(&mut ibl.mode, IBL_MODE_SH_L2, "SH-L2（9 系数球谐，默认）");
                    ui.selectable_value(
                        &mut ibl.mode,
                        IBL_MODE_PROBE16,
                        "GlobalProbe 16 桶（与 SCGI patch 同格式）",
                    );
                });
                ui.small(
                    "高光始终采样预滤波 cubemap；开启 SCGI 时，此处的漫反射编码作为 Volume 外与未收敛像素的平滑兜底。",
                );
            });
        });
    }

    fn show_scgi_card(ui: &mut egui::Ui, ibl: &mut IblSettings, gi: &mut GiSettings) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            let was_enabled = gi.enabled;
            ui.horizontal(|ui| {
                ui.checkbox(&mut gi.enabled, "");
                ui.strong("表面缓存全局光照（SCGI · ④.5 段屏幕空间混合多跳）");
                if gi.enabled && !was_enabled && !ibl.enabled {
                    // 合成阶段要求 ibl_enabled != 0 才会混合 SCGI，勾上 GI 时顺带确保底座开启
                    ibl.enabled = true;
                }
            });

            ui.add_enabled_ui(gi.enabled, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut gi.estimation, "辐照度估计（光线求交采样）");
                    ui.checkbox(&mut gi.scgi, "合成阶段注入 SCGI（关 = 退回纯 IBL 对比）");
                    ui.checkbox(&mut gi.force_update, "强制每帧更新（性能测试）")
                        .on_hover_text("开 = 不因场景/相机静止而跳过：每帧都跑全量 world-side + 屏幕链。\n用于量真实每帧开销（冻结会稀释 gi_ms）。等价 BRP gi_set {\"force_update\":true}。");
                    ui.checkbox(&mut gi.multi_bounce, "多跳反弹（命中点读缓存）");
                    if ui
                        .checkbox(&mut gi.bounce_alloc, "多跳另行申请 bounce patch")
                        .changed()
                    {
                        gi.sync_quality_tag();
                    }
                    if ui
                        .checkbox(&mut gi.mask_alpha_test, "树冠/栅栏 MASK 透光求交")
                        .on_hover_text("开启时 TLAS 将 MASK 材质标为非不透明并在射线求交中做 alpha test，让阳光和天光穿透树冠与铁网。")
                        .changed()
                    {
                        gi.sync_quality_tag();
                    }
                    ui.checkbox(&mut gi.auto_volume, "户外自动扩展 Volume 覆盖");
                });
                ui.separator();

                let r = &GI_PARAM_RANGES;
                ui.strong("合成端真实感融合");
                ui.add(
                    egui::Slider::new(&mut gi.gi_intensity, r.gi_intensity.clone())
                        .text("SCGI 间接漫反射强度（1.0 = E=πL 能量守恒）")
                        .fixed_decimals(2),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut gi.specular_occlusion, "间接高光遮蔽（消背阴泛灰塑料感）")
                        .on_hover_text("由 SCGI 与 IBL 辐照度比值推导低频环境遮蔽，并结合粗糙度与视角衰减 ibl.specular。");
                });
                ui.add_enabled_ui(gi.specular_occlusion, |ui| {
                    ui.add(
                        egui::Slider::new(
                            &mut gi.specular_occlusion_strength,
                            r.specular_occlusion_strength.clone(),
                        )
                        .text("间接高光遮蔽强度（0 = 关 / 1 = 全量）")
                        .fixed_decimals(2),
                    );
                });
                ui.separator();

                ui.strong("画质档位");
                ui.horizontal_wrapped(|ui| {
                    for quality in [
                        GiQuality::Low,
                        GiQuality::Medium,
                        GiQuality::High,
                        GiQuality::Ultra,
                        GiQuality::Custom,
                    ] {
                        if ui
                            .selectable_label(gi.quality == quality, quality.label())
                            .clicked()
                        {
                            quality.apply(gi);
                        }
                    }
                });
                ui.small(
                    "选档一次性写好样本/滤波/去噪/预算；下面任何单项改到与档位不符即转 Custom。",
                );
                ui.checkbox(
                    &mut gi.patch_seeding,
                    "新 patch 用上一帧屏幕辐照度做种子",
                );
                ui.separator();

                let mut preset_field_changed = false;
                ui.strong("光线预算与采样");
                ui.horizontal_wrapped(|ui| {
                    ui.label("每 patch 样本档：");
                    for tier in r.sample_tiers {
                        if ui
                            .selectable_value(&mut gi.samples, tier, format!("{tier}"))
                            .changed()
                        {
                            preset_field_changed = true;
                        }
                    }
                    ui.separator();
                    ui.label("新 patch 预热倍率：");
                    for tier in r.warmup_tiers {
                        if ui
                            .selectable_value(&mut gi.warmup, tier, format!("{tier}×"))
                            .changed()
                        {
                            preset_field_changed = true;
                        }
                    }
                });

                let mut budget_wan = gi.budget as f32 / 10_000.0;
                if ui
                    .add(
                        egui::Slider::new(&mut budget_wan, r.budget_ui_wan.clone())
                            .text("射线预算（万条/帧，超预算自动降档）")
                            .fixed_decimals(1),
                    )
                    .changed()
                {
                    gi.budget = (budget_wan * 10_000.0).round().max(r.budget_min as f32) as u32;
                    preset_field_changed = true;
                }

                ui.add(
                    egui::Slider::new(&mut gi.emissive_intensity, r.emissive_intensity_ui.clone())
                        .text("自发光间接光强度倍数")
                        .fixed_decimals(2),
                );
                ui.add(
                    egui::Slider::new(&mut gi.light_samples, r.light_samples_ui.clone())
                        .text("光源侧重要采样清单条数")
                        .fixed_decimals(0),
                );
                if ui
                    .add(
                        egui::Slider::new(&mut gi.rotation_stride, r.rotation_stride.clone())
                            .text("稳态主动轮转分母 1/N（1 = 全估 / 3 = 中档）")
                            .fixed_decimals(0),
                    )
                    .changed()
                {
                    preset_field_changed = true;
                }
                if ui
                    .add(
                        egui::Slider::new(&mut gi.short_hysteresis, r.short_hysteresis.clone())
                            .text("短时滞后权重（越小越跟手）")
                            .fixed_decimals(2),
                    )
                    .changed()
                {
                    preset_field_changed = true;
                }
                ui.separator();

                ui.strong("空间与时域滤波（屏幕空间解析链）");
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut gi.spatial_filter, "切平面空间滤波");
                    ui.checkbox(&mut gi.temporal_filter, "时域后滤波");
                    ui.checkbox(&mut gi.upsample_bilinear, "上采样退回纯双线性（A/B）");
                });
                if ui
                    .add(
                        egui::Slider::new(&mut gi.spatial_radius, r.spatial_radius.clone())
                            .text("空间滤波半径（体素倍数）")
                            .fixed_decimals(2),
                    )
                    .changed()
                {
                    preset_field_changed = true;
                }
                ui.add(
                    egui::Slider::new(&mut gi.temporal_smoothing, r.temporal_smoothing.clone())
                        .text("时域平滑度")
                        .fixed_decimals(2),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Slider::new(&mut gi.lookup_samples, r.lookup_samples.clone())
                                .text("1/4 查表样本数")
                                .fixed_decimals(0),
                        )
                        .changed()
                    {
                        preset_field_changed = true;
                    }
                    if ui
                        .add(
                            egui::Slider::new(&mut gi.denoise_passes, r.denoise_passes.clone())
                                .text("3×3 去噪遍数")
                                .fixed_decimals(0),
                        )
                        .changed()
                    {
                        preset_field_changed = true;
                    }
                });
                if preset_field_changed {
                    gi.sync_quality_tag();
                }
            });
        });
    }

    fn show_debug_and_maintenance(ui: &mut egui::Ui, gi: &mut GiSettings) {
        let debug_active = gi.view != 0;
        let header = if debug_active {
            format!("调试视图与缓存维护（当前视图 #{} 已启用）", gi.view)
        } else {
            "调试视图与缓存维护（日常渲染无需展开）".to_owned()
        };
        egui::CollapsingHeader::new(header)
            .default_open(debug_active)
            .show(ui, |ui| {
                ui.strong("调试可视化（view > 0 时接管屏幕输出）");
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt("gi_view")
                        .selected_text(
                            VIEWS
                                .iter()
                                .find(|(v, _)| *v == gi.view)
                                .map_or("未知", |(_, name)| *name),
                        )
                        .width(380.0)
                        .show_ui(ui, |ui| {
                            for &(value, name) in VIEWS {
                                ui.selectable_value(&mut gi.view, value, name);
                            }
                        });
                    if gi.view != 0 && ui.button("返回正常画面").clicked() {
                        gi.view = 0;
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("调试形态：");
                    for &(value, name) in FORMS {
                        ui.selectable_value(&mut gi.form, value, name);
                    }
                });
                ui.separator();

                ui.strong("体素格子线框（SCGI Volume 网格）");
                ui.checkbox(&mut gi.voxel_wire, "叠画体素线框（与调试视图正交）");
                let wire_on = gi.voxel_wire;
                ui.add_enabled_ui(wire_on, |ui| {
                    ui.checkbox(
                        &mut gi.voxel_wire_finest_only,
                        "只画最细级（看单个体素粗细）",
                    );
                    ui.add(
                        egui::Slider::new(
                            &mut gi.voxel_wire_shrink,
                            GI_PARAM_RANGES.voxel_wire_shrink.clone(),
                        )
                        .text("收缩比例（0 = 满格 / 0.5 = 收到体素中心）"),
                    );
                });

                ui.strong("表面缓存播种与池整理");
                ui.horizontal_wrapped(|ui| {
                    ui.label("采集法线：");
                    ui.selectable_value(&mut gi.normal_source, 0, "深度差分平面法线（默认）");
                    ui.selectable_value(&mut gi.normal_source, 1, "G-buffer 着色法线（A/B）");
                });
                ui.checkbox(&mut gi.seed, "屏幕播种（关 = 冻结新分配，只回收）");
                if ui
                    .add(
                        egui::Slider::new(
                            &mut gi.defrag_waves,
                            GI_PARAM_RANGES.defrag_waves.clone(),
                        )
                        .text("每帧整理波数（每波 512 条）")
                        .fixed_decimals(0),
                    )
                    .changed()
                {
                    gi.sync_quality_tag();
                }
                ui.separator();

                let config = gi.config;
                ui.strong("Volume / 池规格（只读）");
                ui.monospace(format!(
                    "Size {:.1} m / Res {} / 级联 {} / 体素 {:.3} m / 池 {}",
                    config.size(),
                    config.res,
                    config.cascades,
                    config.voxel_min,
                    config.capacity,
                ));
                ui.small(
                    "改规格只能在关态：BRP gi_set {\"enabled\":false, \"size\":…, \"cascades\":…}",
                );
            });
    }

    fn badge(ui: &mut egui::Ui, name: &str, state: TraceState, ms: Option<f32>) {
        let color = match state {
            TraceState::Recorded => egui::Color32::from_rgb(95, 205, 120),
            TraceState::Disabled => egui::Color32::from_rgb(135, 140, 150),
            TraceState::AutoSkipped => egui::Color32::from_rgb(220, 185, 85),
            TraceState::NotReady => egui::Color32::from_rgb(130, 175, 220),
            TraceState::Unknown => egui::Color32::from_rgb(215, 130, 95),
        };
        let text = match (state, ms) {
            (TraceState::Recorded, Some(v)) => {
                format!("{name}: {} {} ({v:.3} ms)", state.glyph(), state.label())
            }
            _ => format!("{name}: {} {}", state.glyph(), state.label()),
        };
        ui.colored_label(color, text);
    }
}
