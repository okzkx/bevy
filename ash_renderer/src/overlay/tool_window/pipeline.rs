//! 渲染管线总览页（10.5 新首页）：把 `record.rs` 的九段录制顺序摊成一条链，
//! 每行显示本帧状态、已打点的 GPU 耗时、可写开关与详情入口。
//!
//! 数据来源：状态与原因来自 [`FrameTrace`]（`draw_frame` 每帧按既有门控填，
//! 只读、不反向控制）；耗时来自 [`PerfLedger::latest`]，只给有 `TimestampPoint`
//! 的段，子段标"—"表示并入父段，不伪造读数。
//!
//! 开关边界：只写既有 `*Settings.enabled`（RT 调试图写 `debug`），骨架段
//!（①/④/合成/⑧ 骨架/⑨/⑥）锁定为常开，不提供 framegraph 级跳过。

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
    /// 合成/⑧ 下的 feature 子行是否展开。
    pub(in crate::overlay) features_open: bool,
}

impl Default for PipelinePageState {
    fn default() -> Self {
        Self {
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

/// 链行静态规格：顺序 = 展示顺序（子行紧跟在父行之后）。
#[derive(Clone, Copy)]
struct RowSpec {
    id: SegmentId,
    /// 子行缩进 + "└" 前缀。
    indent: bool,
    toggle: Option<Toggle>,
    detail: Option<ToolPage>,
    /// 锁定行：显"常开"并给出原因。
    lock: Option<&'static str>,
    /// 无开关但非骨架：显这段文字（如"随③"/"自动"）。
    note: Option<&'static str>,
    /// 可折叠父行（合成/⑧）。
    expandable: bool,
}

const SPECS: &[RowSpec] = &[
    RowSpec {
        id: SegmentId::FrameStart,
        indent: false,
        toggle: None,
        detail: None,
        lock: Some("骨架：进场 + 计时起点，每帧都录"),
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Ibl,
        indent: false,
        toggle: Some(Toggle::Ibl),
        detail: Some(ToolPage::Ibl),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::RayTracingTlas,
        indent: false,
        toggle: Some(Toggle::RayTracingTlas),
        detail: Some(ToolPage::RayTracing),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::RayTracingDebug,
        indent: false,
        toggle: Some(Toggle::RayTracingDebug),
        detail: Some(ToolPage::RayTracing),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::FrustumCull,
        indent: false,
        toggle: Some(Toggle::Cull),
        detail: Some(ToolPage::Culling),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::HiZOcclusion,
        indent: false,
        toggle: Some(Toggle::Occlusion),
        detail: Some(ToolPage::Culling),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Lod,
        indent: false,
        toggle: Some(Toggle::Lod),
        detail: Some(ToolPage::Culling),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Indirect,
        indent: false,
        toggle: None,
        detail: Some(ToolPage::Culling),
        lock: None,
        note: Some("自动"),
        expandable: false,
    },
    RowSpec {
        id: SegmentId::ShadowCommands,
        indent: false,
        toggle: None,
        detail: Some(ToolPage::Shadow),
        lock: None,
        note: Some("随③"),
        expandable: false,
    },
    RowSpec {
        id: SegmentId::ClusterBuild,
        indent: false,
        toggle: None,
        detail: Some(ToolPage::Shadow),
        lock: None,
        note: Some("自动"),
        expandable: false,
    },
    RowSpec {
        id: SegmentId::TransparentCollect,
        indent: false,
        toggle: None,
        detail: None,
        lock: None,
        note: Some("自动"),
        expandable: false,
    },
    RowSpec {
        id: SegmentId::ComputeTotal,
        indent: false,
        toggle: None,
        detail: None,
        lock: Some("骨架：② compute 小计"),
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::ShadowDepth,
        indent: false,
        toggle: Some(Toggle::Shadow),
        detail: Some(ToolPage::Shadow),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::GBuffer,
        indent: false,
        toggle: None,
        detail: Some(ToolPage::Shading),
        lock: Some("骨架：④ G-buffer，每帧都录"),
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Scgi,
        indent: false,
        toggle: Some(Toggle::Gi),
        detail: Some(ToolPage::Gi),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Ssao,
        indent: false,
        toggle: Some(Toggle::Ssao),
        detail: Some(ToolPage::Ssao),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Composite,
        indent: false,
        toggle: None,
        detail: None,
        lock: Some("骨架：HDR 合成，含天空背景"),
        note: None,
        expandable: true,
    },
    RowSpec {
        id: SegmentId::SubSky,
        indent: true,
        toggle: Some(Toggle::Sky),
        detail: Some(ToolPage::Sky),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::SubExposure,
        indent: true,
        toggle: None,
        detail: Some(ToolPage::Color),
        lock: None,
        note: Some("随模式"),
        expandable: false,
    },
    RowSpec {
        id: SegmentId::SubColorScope,
        indent: true,
        toggle: Some(Toggle::ColorScope),
        detail: Some(ToolPage::Color),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Ssr,
        indent: false,
        toggle: Some(Toggle::Ssr),
        detail: Some(ToolPage::Ssr),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::TransparentForward,
        indent: false,
        toggle: None,
        detail: None,
        lock: None,
        note: Some("自动"),
        expandable: false,
    },
    RowSpec {
        id: SegmentId::HiZReduce,
        indent: false,
        toggle: None,
        detail: None,
        lock: Some("骨架：⑥ Hi-Z 归约"),
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Bloom,
        indent: false,
        toggle: Some(Toggle::Bloom),
        detail: Some(ToolPage::Post),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::PostProcess,
        indent: false,
        toggle: None,
        detail: None,
        lock: Some("骨架：⑧ tonemap + SMAA + UI"),
        note: None,
        expandable: true,
    },
    RowSpec {
        id: SegmentId::SubTonemap,
        indent: true,
        toggle: Some(Toggle::Tonemap),
        detail: Some(ToolPage::Post),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::SubSmaa,
        indent: true,
        toggle: Some(Toggle::Smaa),
        detail: Some(ToolPage::Post),
        lock: None,
        note: None,
        expandable: false,
    },
    RowSpec {
        id: SegmentId::Submit,
        indent: false,
        toggle: None,
        detail: None,
        lock: Some("骨架：⑨ 出场 + 提交"),
        note: None,
        expandable: false,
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
            ui.small("· 点 ▼/▶ 折叠子行；悬停行首看跳过原因");
        });
        ui.separator();
        egui::Grid::new("渲染管线链表")
            .num_columns(4)
            .striped(true)
            .spacing([10.0, 4.0])
            .show(ui, |ui| {
                ui.strong("段");
                ui.strong("ms");
                ui.strong("开关");
                ui.strong("详情");
                ui.end_row();
                for spec in SPECS {
                    if spec.indent && !self.state.features_open {
                        continue;
                    }
                    let status = self.trace.status(spec.id);
                    ui.horizontal(|ui| {
                        if spec.indent {
                            ui.add_space(18.0);
                        }
                        if spec.expandable {
                            let arrow = if self.state.features_open { "▼" } else { "▶" };
                            if ui.small_button(arrow).clicked() {
                                self.state.features_open = !self.state.features_open;
                            }
                        }
                        ui.colored_label(status_color(status.state), status.state.glyph())
                            .on_hover_text(status.reason.unwrap_or(status.state.label()));
                        let name = if spec.indent {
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
                            ui.weak("—").on_hover_text("无独立 GPU 时间点，耗时并入父段");
                        }
                        (state, _) => {
                            ui.weak("—")
                                .on_hover_text(format!("本帧未录制（{}）", state.label()));
                        }
                    }
                    if let Some(toggle) = spec.toggle {
                        match self.toggle_mut(toggle) {
                            Some(flag) => {
                                ui.checkbox(flag, "")
                                    .on_hover_text("写既有 *Settings.enabled，下一帧生效");
                            }
                            None => {
                                ui.weak("未就绪");
                            }
                        }
                    } else if let Some(lock) = spec.lock {
                        ui.weak("常开").on_hover_text(lock);
                    } else {
                        ui.weak(spec.note.unwrap_or("自动"));
                    }
                    if let Some(page) = spec.detail {
                        // 用 link 而不是带框按钮：28 行每帧都要画，按钮的边框/交互层
                        // 是这张表里最贵的一列；link 的点击语义不变。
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
        ui.small("顺序 = record.rs 的九段录制顺序；② 内子段没有独立时间点，只给 ② 小计。");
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
        RenderMode::Metallic => "Metallic",
        RenderMode::Roughness => "Roughness",
        RenderMode::AmbientOcclusion => "材质 AO",
        RenderMode::Reflectance => "Reflectance",
        RenderMode::Depth => "Depth",
        RenderMode::IblDiffuse => "IBL 漫反射",
        RenderMode::IblSpecular => "IBL 高光",
        RenderMode::ProbeBuckets => "Probe 桶",
        RenderMode::Ssao => "SSAO",
    }
}
