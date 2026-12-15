//! 渲染管线总览页：把 `record_frame.rs` 的九段录制顺序摊成一条链，
//! 每行显示本帧状态、已打点的 GPU 耗时、可写开关与详情入口。
//!
//! 全部 Feature 统一整合在下方的管线阶段列表中；默认展开全部阶段与子步骤。

use bevy::prelude::*;

use super::ToolPage;
use crate::render::{
    BloomSettings, ColorScopeSettings, CullSettings, FrameTrace, GiSettings, IblSettings,
    LodSettings, OcclusionSettings, PerfLedger, RayTracingSettings, ReflectionSettings, RenderMode,
    SegmentId, ShadowSettings, SkySettings, SmaaSettings, SsaoSettings, TraceState,
};

/// 管线总览的跨帧 UI 状态（子行折叠）。
#[derive(Resource)]
pub(in crate::overlay) struct PipelinePageState {
    /// ② compute 前置下的 10 个子步骤是否展开（默认收起，保证 ①～⑨ 全阶段与核心 Feature 首屏同屏可见）。
    pub(in crate::overlay) compute_open: bool,
    /// 合成 / ⑧ 下的 feature 子行是否展开（默认展开）。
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

/// 链行上的开关：每种只对应一个既有资源字段。
#[derive(Clone, Copy)]
enum Toggle {
    Ibl,
    RayTracingTlas,
    RayTracingDebug,
    Cull,
    Occlusion,
    Lod,
    Shadow,
    Gi,
    Ssao,
    Ssr,
    Bloom,
    Sky,
    ColorScope,
    Tonemap,
    Smaa,
}

/// 子行折叠分组。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SubGroup {
    None,
    /// ② compute 前置的 10 项子步骤。
    Compute,
    /// 合成 / ⑧ 下的 feature 子行。
    Feature,
}

/// 链行静态规格：顺序 = 展示顺序（子行紧跟在父行之后）。
#[derive(Clone, Copy)]
struct RowSpec {
    id: SegmentId,
    /// 归属哪个折叠子组（`None` = 顶层主段）。
    group: SubGroup,
    toggle: Option<Toggle>,
    detail: Option<ToolPage>,
    /// 锁定行：显"常开"并给出原因。
    lock: Option<&'static str>,
    /// 无开关但非骨架：显这段文字（如"随③"/"自动"）。
    note: Option<&'static str>,
    /// 若本行是可折叠父行，对应控制的折叠组。
    expand_target: SubGroup,
}

const SPECS: &[RowSpec] = &[
    RowSpec {
        id: SegmentId::FrameStart,
        group: SubGroup::None,
        toggle: None,
        detail: None,
        lock: Some("骨架：进场 + 计时起点，每帧都录"),
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::ComputeTotal,
        group: SubGroup::None,
        toggle: None,
        detail: None,
        lock: Some("骨架：② compute 前置总段（点击左侧 ▶/▼ 展开/收起 10 项子步骤）"),
        note: None,
        expand_target: SubGroup::Compute,
    },
    RowSpec {
        id: SegmentId::Ibl,
        group: SubGroup::Compute,
        toggle: Some(Toggle::Ibl),
        detail: Some(ToolPage::Gi),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::RayTracingTlas,
        group: SubGroup::Compute,
        toggle: Some(Toggle::RayTracingTlas),
        detail: Some(ToolPage::RayTracing),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::RayTracingDebug,
        group: SubGroup::Compute,
        toggle: Some(Toggle::RayTracingDebug),
        detail: Some(ToolPage::RayTracing),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::FrustumCull,
        group: SubGroup::Compute,
        toggle: Some(Toggle::Cull),
        detail: Some(ToolPage::Culling),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::HiZOcclusion,
        group: SubGroup::Compute,
        toggle: Some(Toggle::Occlusion),
        detail: Some(ToolPage::Culling),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::Lod,
        group: SubGroup::Compute,
        toggle: Some(Toggle::Lod),
        detail: Some(ToolPage::Culling),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::Indirect,
        group: SubGroup::Compute,
        toggle: None,
        detail: Some(ToolPage::Culling),
        lock: None,
        note: Some("自动"),
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::ShadowCommands,
        group: SubGroup::Compute,
        toggle: None,
        detail: Some(ToolPage::Shadow),
        lock: None,
        note: Some("随③"),
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::ClusterBuild,
        group: SubGroup::Compute,
        toggle: None,
        detail: Some(ToolPage::Shadow),
        lock: None,
        note: Some("自动"),
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::TransparentCollect,
        group: SubGroup::Compute,
        toggle: None,
        detail: None,
        lock: None,
        note: Some("自动"),
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::ShadowDepth,
        group: SubGroup::None,
        toggle: Some(Toggle::Shadow),
        detail: Some(ToolPage::Shadow),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::GBuffer,
        group: SubGroup::None,
        toggle: None,
        detail: Some(ToolPage::Shading),
        lock: Some("骨架：④ G-buffer，每帧都录"),
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::Scgi,
        group: SubGroup::None,
        toggle: Some(Toggle::Gi),
        detail: Some(ToolPage::Gi),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::Ssao,
        group: SubGroup::None,
        toggle: Some(Toggle::Ssao),
        detail: Some(ToolPage::Ssao),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::Composite,
        group: SubGroup::None,
        toggle: None,
        detail: None,
        lock: Some("骨架：HDR 合成，含天空背景"),
        note: None,
        expand_target: SubGroup::Feature,
    },
    RowSpec {
        id: SegmentId::SubSky,
        group: SubGroup::Feature,
        toggle: Some(Toggle::Sky),
        detail: Some(ToolPage::Sky),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::SubExposure,
        group: SubGroup::Feature,
        toggle: None,
        detail: Some(ToolPage::Color),
        lock: None,
        note: Some("随模式"),
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::SubColorScope,
        group: SubGroup::Feature,
        toggle: Some(Toggle::ColorScope),
        detail: Some(ToolPage::Color),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::Ssr,
        group: SubGroup::None,
        toggle: Some(Toggle::Ssr),
        detail: Some(ToolPage::Ssr),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::TransparentForward,
        group: SubGroup::None,
        toggle: None,
        detail: None,
        lock: None,
        note: Some("自动"),
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::HiZReduce,
        group: SubGroup::None,
        toggle: None,
        detail: None,
        lock: Some("骨架：⑥ Hi-Z 归约"),
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::Bloom,
        group: SubGroup::None,
        toggle: Some(Toggle::Bloom),
        detail: Some(ToolPage::Post),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::PostProcess,
        group: SubGroup::None,
        toggle: None,
        detail: None,
        lock: Some("骨架：⑧ tonemap + SMAA + UI"),
        note: None,
        expand_target: SubGroup::Feature,
    },
    RowSpec {
        id: SegmentId::SubTonemap,
        group: SubGroup::Feature,
        toggle: Some(Toggle::Tonemap),
        detail: Some(ToolPage::Post),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::SubSmaa,
        group: SubGroup::Feature,
        toggle: Some(Toggle::Smaa),
        detail: Some(ToolPage::Post),
        lock: None,
        note: None,
        expand_target: SubGroup::None,
    },
    RowSpec {
        id: SegmentId::Submit,
        group: SubGroup::None,
        toggle: None,
        detail: None,
        lock: Some("骨架：⑨ 出场 + 提交"),
        note: None,
        expand_target: SubGroup::None,
    },
];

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
}

impl PipelinePage<'_> {
    /// 返回要跳转到的详情页；未点"详情"时返回当前页（管线总览）。
    pub(in crate::overlay) fn show(mut self, ui: &mut egui::Ui) -> ToolPage {
        let mut jump = None;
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
        });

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
                "▼ 收起 ② compute 子步骤(10)"
            } else {
                "▶ 展开 ② compute 子步骤(10)"
            };
            if ui.small_button(compute_btn).clicked() {
                self.state.compute_open = !self.state.compute_open;
            }
            let feat_btn = if self.state.features_open {
                "▼ 收起合成/后处理子项(5)"
            } else {
                "▶ 展开合成/后处理子项(5)"
            };
            if ui.small_button(feat_btn).clicked() {
                self.state.features_open = !self.state.features_open;
            }
        });
        ui.separator();
        egui::Grid::new("渲染管线链表")
            .num_columns(4)
            .striped(true)
            .spacing([10.0, 2.0])
            .show(ui, |ui| {
                ui.strong("阶段 / Pass & Feature");
                ui.strong("GPU ms");
                ui.strong("开关");
                ui.strong("详情");
                ui.end_row();
                for spec in SPECS {
                    let hidden = match spec.group {
                        SubGroup::None => false,
                        SubGroup::Compute => !self.state.compute_open,
                        SubGroup::Feature => !self.state.features_open,
                    };
                    if hidden {
                        continue;
                    }
                    let indent = spec.group != SubGroup::None;
                    let status = self.trace.status(spec.id);
                    ui.horizontal(|ui| {
                        if indent {
                            ui.add_space(18.0);
                        }
                        match spec.expand_target {
                            SubGroup::None => {}
                            SubGroup::Compute => {
                                let arrow = if self.state.compute_open {
                                    "▼"
                                } else {
                                    "▶"
                                };
                                if ui.small_button(arrow).clicked() {
                                    self.state.compute_open = !self.state.compute_open;
                                }
                            }
                            SubGroup::Feature => {
                                let arrow = if self.state.features_open {
                                    "▼"
                                } else {
                                    "▶"
                                };
                                if ui.small_button(arrow).clicked() {
                                    self.state.features_open = !self.state.features_open;
                                }
                            }
                        }
                        ui.colored_label(status_color(status.state), status.state.glyph())
                            .on_hover_text(status.reason.unwrap_or(status.state.label()));
                        let name = if indent {
                            format!("└ {}", spec.id.label())
                        } else {
                            spec.id.label().to_string()
                        };
                        ui.label(name);
                    });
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
                    if let Some(toggle) = spec.toggle {
                        let gi_was_off = matches!(toggle, Toggle::Gi) && !self.gi.enabled;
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
                    } else if let Some(lock) = spec.lock {
                        ui.weak("常开").on_hover_text(lock);
                    } else {
                        ui.weak(spec.note.unwrap_or("自动"));
                    }
                    if let Some(page) = spec.detail {
                        if ui.link("详情").clicked() {
                            jump = Some(page);
                        }
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });
        ui.separator();
        ui.small("顺序 = record_frame.rs 的九段录制顺序；点击「② compute 前置」或「合成 / ⑧ 后处理」左侧 ▼/▶ 可收起/展开对应子项。");
        jump.unwrap_or(ToolPage::Pipeline)
    }

    /// 链行开关 → 既有资源字段；RT 资源缺席时返回 None（行内显"未就绪"）。
    fn toggle_mut(&mut self, toggle: Toggle) -> Option<&mut bool> {
        match toggle {
            Toggle::Ibl => Some(&mut self.ibl.enabled),
            Toggle::RayTracingTlas => self.ray_tracing.as_deref_mut().map(|s| &mut s.enabled),
            Toggle::RayTracingDebug => self.ray_tracing.as_deref_mut().map(|s| &mut s.debug),
            Toggle::Cull => Some(&mut self.cull.enabled),
            Toggle::Occlusion => Some(&mut self.occlusion.enabled),
            Toggle::Lod => Some(&mut self.lod.enabled),
            Toggle::Shadow => Some(&mut self.shadow.enabled),
            Toggle::Gi => Some(&mut self.gi.enabled),
            Toggle::Ssao => Some(&mut self.ssao.enabled),
            Toggle::Ssr => Some(&mut self.reflection.enabled),
            Toggle::Bloom => Some(&mut self.bloom.enabled),
            Toggle::Sky => Some(&mut self.sky.enabled),
            Toggle::ColorScope => Some(&mut self.color_scope.enabled),
            Toggle::Tonemap => Some(&mut self.bloom.tonemap),
            Toggle::Smaa => Some(&mut self.smaa.enabled),
        }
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
