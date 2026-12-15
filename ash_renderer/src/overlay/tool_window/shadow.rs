//! 阴影页（Shadow v2）：四档质量画像、实时 6 段 GPU 计时、缓存命中率、
//! 柔和度/接触阴影/MASK 级联控制、可视化调试视图与可选 RT 太阳阴影实验后端。
//! 控件与 BRP `shadow_set` 共用 [`SHADOW_PARAM_RANGES`] 唯一范围校验真源。

use crate::render::{
    FrameTrace, PerfLedger, SegmentId, ShadowBackend, ShadowDebugMode, ShadowQuality,
    ShadowSettings, ShadowUiSnapshot, SHADOW_PARAM_RANGES,
};

/// 阴影页的一次构建输入。
pub(in crate::overlay) struct ShadowPage<'a> {
    pub(in crate::overlay) shadow: &'a mut ShadowSettings,
    pub(in crate::overlay) trace: &'a FrameTrace,
    pub(in crate::overlay) perf: &'a PerfLedger,
    pub(in crate::overlay) snapshot: Option<ShadowUiSnapshot>,
}

impl ShadowPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self {
            shadow,
            trace,
            perf,
            snapshot,
        } = self;

        Self::show_telemetry(ui, trace, perf, snapshot);
        ui.add_space(6.0);
        Self::show_quality_and_backend(ui, shadow, snapshot);
        ui.add_space(6.0);
        Self::show_parameters(ui, shadow);
        ui.add_space(6.0);
        Self::show_debug_views(ui, shadow);
    }

    fn show_telemetry(
        ui: &mut egui::Ui,
        trace: &FrameTrace,
        perf: &PerfLedger,
        snapshot: Option<ShadowUiSnapshot>,
    ) {
        let commands = trace.status(SegmentId::ShadowCommands);
        let depth = trace.status(SegmentId::ShadowDepth);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("实时诊断读数（与 BRP shadow_stats 同源）");
                ui.separator();
                ui.monospace(format!(
                    "②命令 {} · ③depth {}",
                    commands.state.label(),
                    depth.state.label(),
                ));
            });
            if let Some(s) = perf.latest() {
                let total = s.gpu_shadow_build_ms + s.gpu_shadow_ms + s.gpu_shadow_eval_ms;
                ui.monospace(format!(
                    "Shadow GPU {total:.3} ms  [build {:.3} · depth {:.3} (c0 {:.3} / c1 {:.3} / c2 {:.3} / c3 {:.3}) · eval {:.3}]",
                    s.gpu_shadow_build_ms,
                    s.gpu_shadow_ms,
                    s.gpu_shadow_c0_ms,
                    s.gpu_shadow_c1_ms,
                    s.gpu_shadow_c2_ms,
                    s.gpu_shadow_c3_ms,
                    s.gpu_shadow_eval_ms,
                ));
            } else {
                ui.small("等待首帧 GPU 计时样本…");
            }
            if let Some(snap) = snapshot {
                let c = snap.cache;
                let skip_pct = if c.total_frames > 0 {
                    c.static_skipped_frames as f64 / c.total_frames as f64 * 100.0
                } else {
                    0.0
                };
                let vram_mib = snap.depth_vram_bytes as f64 / (1024.0 * 1024.0);
                let backend_str = if snap.rt_active {
                    "RT 真值后端活跃"
                } else {
                    "CSM v2 活跃"
                };
                ui.monospace(format!(
                    "{backend_str} · 5 层 {}² {} ({vram_mib:.1} MiB) · 静态跳过 {skip_pct:.1}% ({}/{}) · dirty 0b{:04b}",
                    snap.map_size,
                    snap.depth_format,
                    c.static_skipped_frames,
                    c.total_frames,
                    c.last_dirty_mask,
                ));
                ui.monospace(format!(
                    "splits [{:.1}, {:.1}, {:.1}, {:.1}] m · texel [{:.4}, {:.4}, {:.4}, {:.4}] m",
                    snap.splits[0],
                    snap.splits[1],
                    snap.splits[2],
                    snap.splits[3],
                    snap.texel_world[0],
                    snap.texel_world[1],
                    snap.texel_world[2],
                    snap.texel_world[3],
                ));
            }
        });
    }

    fn show_quality_and_backend(
        ui: &mut egui::Ui,
        shadow: &mut ShadowSettings,
        snapshot: Option<ShadowUiSnapshot>,
    ) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut shadow.enabled, "启用方向光阴影（Shadow v2）");
                ui.separator();
                ui.checkbox(&mut shadow.force_update, "强制每帧全量更新（测试）")
                    .on_hover_text("绕过全静态零重绘与远级联错帧缓存，用于实测全 4 级联光栅开销。");
            });

            ui.add_enabled_ui(shadow.enabled, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("质量档位：");
                    for tier in ShadowQuality::ALL {
                        if ui
                            .selectable_label(shadow.quality == tier, tier.label())
                            .clicked()
                        {
                            shadow.apply_quality(tier);
                        }
                    }
                });
                ui.small("Low=1024²/PCF4 · Medium=1536²/PCSS8+接触 · High=2048²/PCSS12+去噪 · Ultra=2048²/PCSS16+3级MASK。");

                let rt_supported = snapshot.is_some_and(|s| s.rt_supported);
                ui.horizontal_wrapped(|ui| {
                    ui.label("阴影后端：");
                    ui.selectable_value(&mut shadow.backend, ShadowBackend::Csm, "CSM v2（主路）");
                    ui.add_enabled_ui(rt_supported, |ui| {
                        ui.selectable_value(
                            &mut shadow.backend,
                            ShadowBackend::RayTraced,
                            "光线追踪 RT（实验真值）",
                        )
                        .on_hover_text(
                            "复用 TLAS + MASK alpha test 直写同一 R8 ShadowMask，零偏移/零级联真值对照。",
                        );
                    });
                    if !rt_supported {
                        ui.small("（当前设备不支持或未启用光线求交）");
                    }
                });
            });
        });
    }

    fn show_parameters(ui: &mut egui::Ui, shadow: &mut ShadowSettings) {
        let r = SHADOW_PARAM_RANGES;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong("核心参数（与 BRP shadow_set 同源校验）");
            ui.add_enabled_ui(shadow.enabled, |ui| {
                ui.add(
                    egui::Slider::new(
                        &mut shadow.shadow_distance,
                        r.shadow_distance.0..=r.shadow_distance.1,
                    )
                    .text("覆盖远距（m）")
                    .fixed_decimals(0),
                );
                ui.add(
                    egui::Slider::new(
                        &mut shadow.sun_angular_radius_deg,
                        r.sun_angular_radius_deg.0..=r.sun_angular_radius_deg.1,
                    )
                    .text("太阳角半径（°，物理半影柔和度）")
                    .fixed_decimals(2),
                );
                ui.add(
                    egui::Slider::new(
                        &mut shadow.mask_cascades,
                        r.mask_cascades.0..=r.mask_cascades.1,
                    )
                    .text("MASK 镂空级联数（1=c0 / 2=c0+c1 / 3=c0..c2）"),
                );
                ui.add(
                    egui::Slider::new(
                        &mut shadow.min_caster_texels,
                        r.min_caster_texels.0..=r.min_caster_texels.1,
                    )
                    .text("远级联亚 texel 剔除阈值（0 = 关闭）")
                    .fixed_decimals(2),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut shadow.backface_culling, "单面背面剔除（BACK）");
                    ui.checkbox(&mut shadow.denoise, "3×3 边缘保持去噪");
                    ui.checkbox(&mut shadow.transparent_receive, "半透明接影");
                });
                ui.separator();
                ui.checkbox(&mut shadow.contact_shadows, "屏幕空间接触阴影（中近距接地）");
                ui.add_enabled_ui(shadow.contact_shadows, |ui| {
                    ui.add(
                        egui::Slider::new(
                            &mut shadow.contact_length,
                            r.contact_length.0..=r.contact_length.1,
                        )
                        .text("接触阴影步进长度（m）")
                        .fixed_decimals(2),
                    );
                    ui.add(
                        egui::Slider::new(
                            &mut shadow.contact_thickness,
                            r.contact_thickness.0..=r.contact_thickness.1,
                        )
                        .text("接触阴影深度厚度（m）")
                        .fixed_decimals(3),
                    );
                });
            });
        });
    }

    fn show_debug_views(ui: &mut egui::Ui, shadow: &mut ShadowSettings) {
        let r = SHADOW_PARAM_RANGES;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong("可视化调试视图");
            ui.horizontal_wrapped(|ui| {
                for mode in ShadowDebugMode::ALL {
                    ui.selectable_value(&mut shadow.debug_mode, mode, mode.label());
                }
            });
            if shadow.debug_mode == ShadowDebugMode::MapSlice {
                ui.horizontal(|ui| {
                    ui.label("预览级联切片：");
                    for slice in r.debug_slice.0..=r.debug_slice.1 {
                        ui.selectable_value(&mut shadow.debug_slice, slice, format!("c{slice}"));
                    }
                });
            }
            ui.separator();
            ui.monospace("BRP: ash_renderer/shadow_set · shadow_compact_set · shadow_stats");
        });
    }
}
