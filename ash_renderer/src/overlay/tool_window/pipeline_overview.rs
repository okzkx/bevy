//! 渲染管线总览页：直接消费单一真源 [`FRAME_STAGES`] 展示 ①～⑪ 整帧着色链，
//! 每行显示三层归属（骨架 / 皮肤 / 工具）、本帧录制状态、已打点 GPU 耗时、可写开关与详情入口。

use bevy::prelude::*;

use super::ToolPage;
use crate::render::{
    debug_draw_port::{OUTLINE_OCCLUDED_ALPHA_RANGE, OUTLINE_WIDTH_RANGE},
    BloomSettings, ColorScopeSettings, CullSettings, FrameTrace, GiSettings, IblSettings,
    LightGizmoSettings, LodSettings, OcclusionSettings, OutlineSettings, OutlineStats, PerfLedger,
    RayTracingSettings, ReflectionSettings, RenderMode, RenderPackTier, ShaderReloadMode,
    ShaderReloadState, ShadowSettings, SkySettings, SmaaSettings, SsaoSettings, StageControl,
    StageDetailPage, StageGroup, StageToggle, TraceState, FRAME_STAGES,
};

/// 管线总览的跨帧 UI 状态（子行折叠）。
#[derive(Resource)]
pub(in crate::overlay) struct PipelinePageState {
    /// ② 前置计算下的 10 个子步骤是否展开（默认收起，保证 ①～⑪ 主阶段首屏同屏可见）。
    pub(in crate::overlay) compute_open: bool,
    /// ⑥ 合成与 ⑨ 后处理下的功能子行是否展开（默认展开）。
    pub(in crate::overlay) features_open: bool,
}

impl Default for PipelinePageState {
    fn default() -> Self {
        Self {
            compute_open: false,
            features_open: true,
        }
    }
}

fn map_detail_page(page: StageDetailPage) -> ToolPage {
    match page {
        StageDetailPage::Culling => ToolPage::Culling,
        StageDetailPage::Shading => ToolPage::Shading,
        StageDetailPage::Shadow => ToolPage::Shadow,
        StageDetailPage::Gi => ToolPage::Gi,
        StageDetailPage::Ssao => ToolPage::Ssao,
        StageDetailPage::Ssr => ToolPage::Ssr,
        StageDetailPage::Sky => ToolPage::Sky,
        StageDetailPage::Post => ToolPage::Post,
        StageDetailPage::Color => ToolPage::Color,
        StageDetailPage::RayTracing => ToolPage::RayTracing,
    }
}

/// 管线总览页的一次构建输入。
pub(in crate::overlay) struct PipelinePage<'a> {
    pub(in crate::overlay) trace: &'a FrameTrace,
    pub(in crate::overlay) perf: &'a PerfLedger,
    pub(in crate::overlay) state: &'a mut PipelinePageState,
    pub(in crate::overlay) mode: RenderMode,
    pub(in crate::overlay) ibl: &'a mut IblSettings,
    pub(in crate::overlay) ray_tracing: Option<&'a mut RayTracingSettings>,
    pub(in crate::overlay) cull: &'a mut CullSettings,
    pub(in crate::overlay) occlusion: &'a mut OcclusionSettings,
    pub(in crate::overlay) lod: &'a mut LodSettings,
    pub(in crate::overlay) shadow: &'a mut ShadowSettings,
    pub(in crate::overlay) gi: &'a mut GiSettings,
    pub(in crate::overlay) ssao: &'a mut SsaoSettings,
    pub(in crate::overlay) reflection: &'a mut ReflectionSettings,
    pub(in crate::overlay) sky: &'a mut SkySettings,
    pub(in crate::overlay) bloom: &'a mut BloomSettings,
    pub(in crate::overlay) smaa: &'a mut SmaaSettings,
    pub(in crate::overlay) color_scope: &'a mut ColorScopeSettings,
    pub(in crate::overlay) shader_reload: &'a mut ShaderReloadState,
    pub(in crate::overlay) light_gizmo_3d: &'a mut LightGizmoSettings,
    pub(in crate::overlay) outline: &'a mut OutlineSettings,
    pub(in crate::overlay) outline_stats: OutlineStats,
}

impl PipelinePage<'_> {
    /// 返回要跳转到的详情页；未点"详情"时返回当前页（管线总览）。
    pub(in crate::overlay) fn show(mut self, ui: &mut egui::Ui) -> ToolPage {
        let mut jump = None;
        self.show_header_bar(ui);
        show_shader_reload_bar(ui, self.shader_reload);
        self.show_legend_bar(ui);
        ui.separator();

        egui::Grid::new("渲染管线链表")
            .num_columns(5)
            .striped(true)
            .spacing([10.0, 2.0])
            .show(ui, |ui| {
                ui.strong("阶段 / Pass & Feature");
                ui.strong("分层");
                ui.strong("GPU ms");
                ui.strong("开关");
                ui.strong("详情");
                ui.end_row();
                for spec in &FRAME_STAGES {
                    let hidden = match spec.group {
                        StageGroup::TopLevel => false,
                        StageGroup::ComputeSub => !self.state.compute_open,
                        StageGroup::CompositeSub | StageGroup::PostSub => !self.state.features_open,
                    };
                    if hidden {
                        continue;
                    }
                    let indent = spec.group != StageGroup::TopLevel;
                    let status = self.trace.status(spec.id);
                    ui.horizontal(|ui| {
                        if indent {
                            ui.add_space(18.0);
                        }
                        if let Some(target_group) = spec.expand_group {
                            let flag = match target_group {
                                StageGroup::ComputeSub => &mut self.state.compute_open,
                                StageGroup::CompositeSub | StageGroup::PostSub => {
                                    &mut self.state.features_open
                                }
                                StageGroup::TopLevel => unreachable!(),
                            };
                            let arrow = if *flag { "▼" } else { "▶" };
                            if ui.small_button(arrow).clicked() {
                                *flag = !*flag;
                            }
                        }
                        ui.colored_label(status_color(status.state), status.state.glyph())
                            .on_hover_text(status.reason.unwrap_or(status.state.label()));
                        let name = if indent {
                            format!("└ {}", spec.label)
                        } else {
                            spec.label.to_owned()
                        };
                        ui.label(name);
                    });
                    let (tier_text, tier_color) = tier_badge(spec.tier);
                    ui.colored_label(tier_color, tier_text);
                    match (status.state, status.ms) {
                        (TraceState::Recorded, Some(ms)) => {
                            ui.monospace(format!("{ms:.3}"));
                        }
                        (TraceState::Recorded, None) => {
                            ui.weak("—")
                                .on_hover_text("无独立 GPU 时间点，耗时并入父段");
                        }
                        (state, _) => {
                            ui.weak("—")
                                .on_hover_text(format!("本帧未录制（{}）", state.label()));
                        }
                    }
                    self.show_control_cell(ui, spec.control);
                    if let Some(page) = spec.detail_page {
                        if ui.link("详情").clicked() {
                            jump = Some(map_detail_page(page));
                        }
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });

        let feature_passes = self.trace.feature_passes();
        if !feature_passes.is_empty() {
            ui.separator();
            ui.strong(format!("独立托管通道（{} 项）", feature_passes.len()));
            egui::Grid::new("独立托管通道列表")
                .num_columns(4)
                .striped(true)
                .spacing([10.0, 2.0])
                .show(ui, |ui| {
                    ui.strong("功能（Feature）");
                    ui.strong("分层");
                    ui.strong("本帧通道");
                    ui.strong("主注入点 / 状态");
                    ui.end_row();
                    for item in feature_passes {
                        ui.horizontal(|ui| {
                            ui.colored_label(status_color(item.state), item.state.glyph())
                                .on_hover_text(item.reason.unwrap_or(item.state.label()));
                            ui.label(item.feature_label)
                                .on_hover_text(format!("id: {}", item.feature_id));
                        });
                        let (tier_text, tier_color) = tier_badge(item.tier);
                        ui.colored_label(tier_color, tier_text);
                        ui.monospace(format!("{}", item.pass_count));
                        let detail = match (item.first_event, item.reason) {
                            (Some(ev), Some(note)) => format!("{ev}（{note}）"),
                            (Some(ev), None) => ev.to_owned(),
                            (None, Some(reason)) => reason.to_owned(),
                            (None, None) => item.state.label().to_owned(),
                        };
                        ui.weak(detail);
                        ui.end_row();
                    }
                });
        }

        ui.separator();
        ui.small("顺序与分组直接取自 FRAME_STAGES 单一真源（①～⑪）；点击 ② / ⑥ / ⑨ 左侧 ▼/▶ 可收起或展开子步骤。");
        jump.unwrap_or(ToolPage::Pipeline)
    }

    fn show_header_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("渲染管线链");
            ui.monospace(format!("帧 #{}", self.trace.frame_no()));
            ui.separator();
            ui.monospace(format!("{} 段录制", self.trace.recorded_count()));
            if let Some(sample) = self.perf.latest() {
                ui.monospace(format!("GPU {:.2} ms", sample.gpu_total_ms));
            }
            ui.separator();
            ui.monospace(mode_name(self.mode));
            ui.separator();
            ui.checkbox(&mut self.light_gizmo_3d.enabled, "光源 Gizmo")
                .on_hover_text(
                    "一键开关场景 3D 光源线框与自发光标记（详细分类见「直接光方向」页）",
                );
            ui.checkbox(&mut self.outline.enabled, "选中描边")
                .on_hover_text(
                    "开关选中物体/子树外轮廓高亮（未选中时零绘制耗时、首次选中前零掩码显存）",
                );
            if self.outline.enabled {
                ui.add(
                    egui::DragValue::new(&mut self.outline.width_px)
                        .range(OUTLINE_WIDTH_RANGE)
                        .speed(0.1)
                        .prefix("宽 ")
                        .suffix("px"),
                );
                ui.add(
                    egui::DragValue::new(&mut self.outline.occluded_alpha)
                        .range(OUTLINE_OCCLUDED_ALPHA_RANGE)
                        .speed(0.02)
                        .prefix("透 "),
                )
                .on_hover_text("被前方几何挡住时的透视轮廓透明度（0 = 隐藏被挡部分）");
                ui.color_edit_button_rgb(&mut self.outline.color_srgb);
                if self.outline_stats.active {
                    ui.weak(format!("{} 图元", self.outline_stats.drawn_primitives));
                }
            }
        });
    }

    fn show_legend_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.small("图例");
            for state in [
                TraceState::Recorded,
                TraceState::Disabled,
                TraceState::AutoSkipped,
                TraceState::NotReady,
                TraceState::Unknown,
            ] {
                ui.colored_label(
                    status_color(state),
                    format!("{} {}", state.glyph(), state.label()),
                );
            }
            ui.separator();
            let compute_btn = if self.state.compute_open {
                "▼ 收起 ② 前置计算子步骤(10)"
            } else {
                "▶ 展开 ② 前置计算子步骤(10)"
            };
            if ui.small_button(compute_btn).clicked() {
                self.state.compute_open = !self.state.compute_open;
            }
            let feat_btn = if self.state.features_open {
                "▼ 收起 ⑥/⑨ 功能子项(5)"
            } else {
                "▶ 展开 ⑥/⑨ 功能子项(5)"
            };
            if ui.small_button(feat_btn).clicked() {
                self.state.features_open = !self.state.features_open;
            }
        });
    }

    fn show_control_cell(&mut self, ui: &mut egui::Ui, control: StageControl) {
        match control {
            StageControl::Toggle(toggle) => {
                let gi_was_off = matches!(toggle, StageToggle::Gi) && !self.gi.enabled;
                let toggled_on = match self.toggle_mut(toggle) {
                    Some(flag) => {
                        let resp = ui
                            .checkbox(flag, "")
                            .on_hover_text("写既有 *Settings.enabled，下一帧生效");
                        resp.changed() && *flag
                    }
                    None => {
                        ui.weak("未就绪");
                        false
                    }
                };
                // 合成阶段要求 ibl_enabled != 0 才注入 SCGI，开启 GI 时联动打开 IBL 底座。
                if gi_was_off && toggled_on && !self.ibl.enabled {
                    self.ibl.enabled = true;
                }
            }
            StageControl::AlwaysOn(reason) => {
                ui.weak("常开").on_hover_text(reason);
            }
            StageControl::Auto(note) => {
                ui.weak(note);
            }
        }
    }

    /// 链行开关 → 既有资源字段；RT 资源缺席时返回 None（行内显"未就绪"）。
    fn toggle_mut(&mut self, toggle: StageToggle) -> Option<&mut bool> {
        match toggle {
            StageToggle::Ibl => Some(&mut self.ibl.enabled),
            StageToggle::RayTracingTlas => self.ray_tracing.as_deref_mut().map(|s| &mut s.enabled),
            StageToggle::RayTracingDebug => self.ray_tracing.as_deref_mut().map(|s| &mut s.debug),
            StageToggle::Cull => Some(&mut self.cull.enabled),
            StageToggle::Occlusion => Some(&mut self.occlusion.enabled),
            StageToggle::Lod => Some(&mut self.lod.enabled),
            StageToggle::Shadow => Some(&mut self.shadow.enabled),
            StageToggle::Gi => Some(&mut self.gi.enabled),
            StageToggle::Ssao => Some(&mut self.ssao.enabled),
            StageToggle::Ssr => Some(&mut self.reflection.enabled),
            StageToggle::Bloom => Some(&mut self.bloom.enabled),
            StageToggle::Sky => Some(&mut self.sky.enabled),
            StageToggle::ColorScope => Some(&mut self.color_scope.enabled),
            StageToggle::Tonemap => Some(&mut self.bloom.tonemap),
            StageToggle::Smaa => Some(&mut self.smaa.enabled),
        }
    }
}

fn tier_badge(tier: RenderPackTier) -> (&'static str, egui::Color32) {
    match tier {
        RenderPackTier::Skeleton => ("骨架", egui::Color32::from_rgb(130, 185, 245)),
        RenderPackTier::Skin => ("皮肤", egui::Color32::from_rgb(235, 185, 115)),
        RenderPackTier::Clothes => ("衣服", egui::Color32::from_rgb(125, 215, 180)),
        RenderPackTier::DebugShell => ("工具", egui::Color32::from_rgb(175, 165, 215)),
    }
}

/// 渲染管线总览页顶部的着色器热重载紧凑状态条（只读展示运行态 + 一键全量重载按钮）。
fn show_shader_reload_bar(ui: &mut egui::Ui, reload: &mut ShaderReloadState) {
    ui.horizontal_wrapped(|ui| {
        let mode_color = match reload.mode {
            ShaderReloadMode::Watching => egui::Color32::from_rgb(90, 200, 120),
            ShaderReloadMode::ManualOnly => egui::Color32::from_rgb(220, 180, 90),
            ShaderReloadMode::Unavailable => egui::Color32::from_rgb(220, 110, 100),
        };
        ui.strong("着色器热重载");
        let badge = ui.colored_label(mode_color, format!("● {}", reload.mode.label_zh()));
        if let Some(dir) = &reload.shaders_dir {
            let cache_desc = reload.cache_dir.as_deref().unwrap_or("已关闭");
            badge.on_hover_text(format!(
                "外部目录：{dir}\n磁盘缓存：{cache_desc}\n启动加载：{:.1} ms（缓存命中 {} / 现编 {}）\n入口 {} 个 / 公共片段 {} 个 / spirv-val {}",
                reload.startup_load_ms,
                reload.startup_cache_hits,
                reload.startup_compiled_count,
                reload.entry_count,
                reload.common_count,
                if reload.spirv_val_available {
                    "已启用"
                } else {
                    "未找到（无条件补丁）"
                }
            ));
        } else if let Some(reason) = &reload.fallback_reason {
            badge.on_hover_text(reason);
        }
        if matches!(
            reload.mode,
            ShaderReloadMode::Watching | ShaderReloadMode::ManualOnly
        ) {
            ui.weak(format!(
                "{} 入口 / {} 公共",
                reload.entry_count, reload.common_count
            ));
            if ui
                .small_button("重载全部")
                .on_hover_text("立即重编当前 shaders 目录下的全部入口并重建同接口管线")
                .clicked()
            {
                reload.request_manual(None);
            }
        }
        if let Some(last) = &reload.last {
            ui.separator();
            if last.ok {
                ui.colored_label(
                    egui::Color32::from_rgb(120, 215, 145),
                    format!(
                        "最近成功 #{}: {:.1} ms（{} 管线）",
                        last.generation,
                        last.elapsed_ms,
                        last.rebuilt_pipelines.len()
                    ),
                )
                .on_hover_text(format!(
                    "触发：{}\n着色器：{}\n重建管线：{}",
                    last.trigger.label_zh(),
                    last.stems.join(", "),
                    last.rebuilt_pipelines.join(", ")
                ));
            } else {
                let tag = if last.requires_restart {
                    "接口变动（需重启）"
                } else {
                    "编译失败（已保留旧管线）"
                };
                ui.colored_label(
                    egui::Color32::from_rgb(240, 110, 95),
                    format!("最近失败 #{}: {tag}", last.generation),
                )
                .on_hover_text(last.error.as_deref().unwrap_or("未知错误"));
            }
        } else if reload.mode == ShaderReloadMode::Watching {
            ui.weak("等待保存触发");
        }
    });
    if let Some(last) = &reload.last
        && !last.ok
        && let Some(err) = &last.error
    {
        let first_line = err.lines().next().unwrap_or(err.as_str());
        ui.colored_label(
            egui::Color32::from_rgb(240, 145, 120),
            format!("└ {first_line}"),
        )
        .on_hover_text(err);
    }
}

fn status_color(state: TraceState) -> egui::Color32 {
    match state {
        TraceState::Recorded => egui::Color32::from_rgb(90, 200, 120),
        TraceState::Disabled => egui::Color32::GRAY,
        TraceState::AutoSkipped => egui::Color32::YELLOW,
        TraceState::NotReady => egui::Color32::LIGHT_BLUE,
        TraceState::Unknown => egui::Color32::from_rgb(230, 120, 80),
    }
}

fn mode_name(mode: RenderMode) -> &'static str {
    match mode {
        RenderMode::Lambert => "Lambert",
        RenderMode::Unlit => "Unlit",
        RenderMode::Normal => "Normal",
        RenderMode::Position => "Position",
        RenderMode::Depth => "Depth",
        RenderMode::Metallic => "Metallic",
        RenderMode::Roughness => "Roughness",
        RenderMode::AmbientOcclusion => "AO(材质)",
        RenderMode::Reflectance => "Reflectance",
        RenderMode::IblDiffuse => "IBL 漫反射",
        RenderMode::IblSpecular => "IBL 高光",
        RenderMode::ProbeBuckets => "探针 16 桶",
        RenderMode::Ssao => "SSAO",
    }
}
