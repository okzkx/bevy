//! overlay 业务——工具窗口：全部调试 UI 合并成一个窗口，左侧分组导航、
//! 右侧当前页内容。窗口默认折叠成标题栏，点标题展开；坐标轴指示器不进本窗口，
//! 永远显示（[`crate::overlay::widgets::axis_gizmo`]）。
//!
//! 加新页 = 本目录独立 rs 文件写页面 struct（`show(self, ui)` 只画内容，不建窗口）、
//! [`ToolPage`] 加一项并挂进 [`GROUPS`]、[`ToolWindowParams::show`] 的页面分发加
//! 一个分支（页面读写的资源进 [`ToolWindowParams`] 束）。
//!
//! 与框架的接口：framework pass 每帧调 [`ToolWindowParams::tick_snapshot`]
//!（节拍底座）、以 [`ToolWindowParams::changed`] 计入面板触发集、在 begin/end
//! pass 之间调 [`ToolWindowParams::show`]；资源由 [`insert_tool_window_resources`]
//! 在 Startup 落地。

pub(super) mod color;
pub(super) mod culling;
pub(super) mod entity_tree;
pub(super) mod frame_stats;
pub(super) mod gi;
pub(super) mod ibl;
pub(super) mod monitor;
pub(super) mod pipeline;
pub(super) mod shading;
pub(super) mod sky;
pub(super) mod ssr;

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::render::{
    BloomSettings, ColorScopeReader, ColorScopeSettings, ColorScopeTargets, Context,
    CullDiagnostics, CullSettings, ExposureSettings, FrameSyncSettings, GiSettings, IblSettings,
    ImageCache, IndirectStats, LodDiagnostics, LodSettings, MeshPool, MonitorHistory,
    OcclusionDiagnostics, OcclusionSettings, PerfLedger, ReflectionSettings, RenderMode,
    ShadowSettings, SkySettings, SmaaSettings, SsaoSettings,
};
use crate::scene::{TransformEditQueue, WorkloadSettings};
use color::{ColorPage, ColorPageState};
use culling::CullingPage;
use entity_tree::{
    EntityTreePage, EntityTreeState, SelectedDetails, SelectedEntity, TexturePreviewHandles,
    TextureThumbnails, TransformDragCache,
};
use frame_stats::{ChunkRows, FpsMeter, FrameStatsPage, PerfPanelCache, RendererStats};
use gi::GiPage;
use ibl::IblPage;
use monitor::MonitorPage;
use pipeline::PipelinePage;
use shading::ShadingPage;
use sky::SkyPage;
use ssr::SsrPage;

/// 工具窗口的页面。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum ToolPage {
    Shading,
    Culling,
    Pipeline,
    Sky,
    Ibl,
    Ssr,
    Gi,
    Color,
    FrameStats,
    Monitor,
    EntityTree,
}

impl ToolPage {
    fn title(self) -> &'static str {
        match self {
            Self::Shading => "着色模式",
            Self::Culling => "剔除与 LOD",
            Self::Pipeline => "管线控制",
            Self::Sky => "程序化天空盒",
            Self::Ibl => "环境光照 IBL",
            Self::Ssr => "屏幕空间反射",
            Self::Gi => "表面缓存 GI",
            Self::Color => "颜色校验",
            Self::FrameStats => "帧统计",
            Self::Monitor => "持续监控",
            Self::EntityTree => "实体层级树",
        }
    }
}

/// 导航分组：(组名, 组内页面)，按显示顺序。
const GROUPS: &[(&str, &[ToolPage])] = &[
    (
        "渲染",
        &[
            ToolPage::Shading,
            ToolPage::Culling,
            ToolPage::Pipeline,
            ToolPage::Sky,
            ToolPage::Ibl,
            ToolPage::Ssr,
            ToolPage::Gi,
            ToolPage::Color,
        ],
    ),
    ("性能", &[ToolPage::FrameStats, ToolPage::Monitor]),
    ("场景", &[ToolPage::EntityTree]),
];

/// 工具窗口的导航状态：当前页 + 各分组折叠态（下标对应 [`GROUPS`]）。
#[derive(Resource)]
pub(in crate::overlay) struct ToolWindowState {
    page: ToolPage,
    group_open: [bool; GROUPS.len()],
}

impl Default for ToolWindowState {
    fn default() -> Self {
        Self {
            page: ToolPage::FrameStats,
            group_open: [true; GROUPS.len()],
        }
    }
}

/// 工具窗口外壳的一次构建输入：[`ToolWindowParams::show`] 每帧组好，页面内容由
/// `show` 的闭包按页分发。
struct ToolWindow<'a> {
    ctx: &'a egui::Context,
    state: &'a mut ToolWindowState,
}

/// 左侧导航栏宽度（points）。
const NAV_WIDTH: f32 = 150.0;

impl ToolWindow<'_> {
    fn show(self, page_ui: impl FnOnce(&mut egui::Ui, ToolPage)) {
        let Self { ctx, state } = self;
        egui::Window::new("工具窗口")
            .default_open(false)
            .default_pos(egui::pos2(12.0, 12.0)) // 左上角，points
            .default_size(egui::vec2(720.0, 480.0))
            .min_size(egui::vec2(420.0, 240.0))
            .resizable(true)
            .show(ctx, |ui| {
                let height = ui.available_height();
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(NAV_WIDTH, height),
                        egui::Layout::top_down_justified(egui::Align::Min),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("工具窗口导航")
                                .auto_shrink([false, false])
                                .show(ui, |ui| show_nav(ui, state));
                        },
                    );
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.heading(state.page.title());
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .id_salt(("工具窗口页面", state.page))
                            .auto_shrink([false, false])
                            .show(ui, |ui| page_ui(ui, state.page));
                    });
                });
            });
    }
}

/// 导航树：分组标题点击折叠/展开，页面项点击切页，当前页高亮。
fn show_nav(ui: &mut egui::Ui, state: &mut ToolWindowState) {
    for (i, (group, pages)) in GROUPS.iter().enumerate() {
        let open = &mut state.group_open[i];
        let arrow = if *open { "▼" } else { "▶" };
        if ui
            .selectable_label(
                false,
                egui::RichText::new(format!("{arrow} {group}")).strong(),
            )
            .clicked()
        {
            *open = !*open;
        }
        if !*open {
            continue;
        }
        ui.indent(group, |ui| {
            for &page in *pages {
                if ui
                    .selectable_label(state.page == page, page.title())
                    .clicked()
                {
                    state.page = page;
                }
            }
        });
    }
}

/// 字节 → MiB（读数行显示口径）。
pub(super) fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// 字节 → GiB（读数行显示口径）。
pub(super) fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

/// Startup：工具窗口各页的状态资源落地（着色模式由 driver 的宿主插件插入）。
pub(in crate::overlay) fn insert_tool_window_resources(commands: &mut Commands) {
    commands.insert_resource(ToolWindowState::default());
    commands.insert_resource(SelectedEntity::default());
    // 默认脏 = 首帧立树
    commands.insert_resource(EntityTreeState::default());
    // 采集系统每帧重写，Startup 先落空壳
    commands.insert_resource(SelectedDetails::default());
    commands.insert_resource(TransformDragCache::default());
    // 贴图预览：采集侧缩略图缓存 + UI 侧句柄缓存
    commands.insert_resource(TextureThumbnails::default());
    commands.insert_resource(TexturePreviewHandles::default());
    commands.insert_resource(FpsMeter::default());
    // 随 fps 快照节奏采样，窗口显隐不影响记账
    commands.insert_resource(MonitorHistory::default());
    commands.insert_resource(PerfPanelCache::default());
    // 颜色校验：CbCr 热力图纹理缓存（快照帧号换图）
    commands.insert_resource(ColorPageState::default());
}

/// 工具窗口各页的参数束：各页读写的资源合成一个 SystemParam（避开系统参数
/// 16 个上限），新增页面件全走这里，不撑大 pass 签名。
#[derive(SystemParam)]
pub(in crate::overlay) struct ToolWindowParams<'w, 's> {
    stats: RendererStats<'w>,
    mode: ResMut<'w, RenderMode>,
    tool_state: ResMut<'w, ToolWindowState>,
    selected: ResMut<'w, SelectedEntity>,
    fps: ResMut<'w, FpsMeter>,
    /// 分位数面板缓存：0.5s 重算
    pct_cache: ResMut<'w, PerfPanelCache>,
    /// 持续监控历史：fps 快照刷新时采样入账
    history: ResMut<'w, MonitorHistory>,
    /// Vulkan 上下文（显存堆级读数；init 前空帧缺席）
    vulkan: Option<Res<'w, Context>>,
    /// 树拍平缓存：维护系统产，pass 只读；展开/收起写回
    tree_state: ResMut<'w, EntityTreeState>,
    /// 属性快照（采集系统产，只读消费）
    details: Res<'w, SelectedDetails>,
    /// 图预览句柄缓存（UI 侧首见建句柄，采集侧收缩）
    previews: ResMut<'w, TexturePreviewHandles>,
    drag_cache: ResMut<'w, TransformDragCache>,
    /// Transform 编辑排队（pass 产，编辑落地系统消费）
    edit_queue: ResMut<'w, TransformEditQueue>,
    // 以下 *_settings 由 checkbox/滑杆就地写（draw_frame 读，BRP 同名方法写同一份）；
    // *_diag/*_stats 由 draw_frame 每帧刷新，只读展示
    cull_settings: ResMut<'w, CullSettings>,
    cull_diag: Res<'w, CullDiagnostics>,
    occlusion_settings: ResMut<'w, OcclusionSettings>,
    occlusion_diag: Res<'w, OcclusionDiagnostics>,
    lod_settings: ResMut<'w, LodSettings>,
    lod_diag: Res<'w, LodDiagnostics>,
    indirect_stats: Res<'w, IndirectStats>,
    /// chunk 盘点（块数与成员总数计量行）
    chunks: ChunkRows<'w, 's>,
    /// 帧样本账（分位数/显存/注入读数）
    perf: Res<'w, PerfLedger>,
    /// 帧率同步开关与刷新率读数（checkbox 写，apply_frame_sync 读）
    frame_sync: ResMut<'w, FrameSyncSettings>,
    image_cache: Res<'w, ImageCache>,
    mesh_pool: Res<'w, MeshPool>,
    workload: Res<'w, WorkloadSettings>,
    shadow_settings: ResMut<'w, ShadowSettings>,
    bloom_settings: ResMut<'w, BloomSettings>,
    smaa_settings: ResMut<'w, SmaaSettings>,
    sky_settings: ResMut<'w, SkySettings>,
    ibl_settings: ResMut<'w, IblSettings>,
    /// 表面缓存（9.5）：开关/视图/形态/播种/整理（draw_frame 读，BRP gi_set 同源）
    gi_settings: ResMut<'w, GiSettings>,
    /// 屏幕空间环境光遮蔽（10.2）：开关/半径/偏置/强度/步数（BRP ssao_set 同源）
    ssao_settings: ResMut<'w, SsaoSettings>,
    /// 屏幕空间反射（10.3）：开关/步数/距离/厚度/门控/强度（BRP ssr_set 同源）
    reflection_settings: ResMut<'w, ReflectionSettings>,
    /// 颜色校验（9.9）：采样开关（draw_frame 读，BRP color_scope_get 同源）
    color_scope_settings: ResMut<'w, ColorScopeSettings>,
    /// 颜色校验 bins 的 8 Hz 回读节流器
    color_scope_reader: ResMut<'w, ColorScopeReader>,
    /// bins 资源族（init 前缺席）
    color_scope_targets: Option<Res<'w, ColorScopeTargets>>,
    /// 曝光（自动眼适应；颜色页直写）
    exposure_settings: ResMut<'w, ExposureSettings>,
    /// 颜色页跨帧纹理
    color_page: ResMut<'w, ColorPageState>,
}

impl ToolWindowParams<'_, '_> {
    /// 节拍底座（每帧调用，不隶属 pass）：fps 快照 + 监控采样 + 分位缓存，跳过帧
    /// 也要推进。返回本帧是否刚刷新快照（面板 pass 触发源之一）。
    pub(in crate::overlay) fn tick_snapshot(&mut self, delta_secs: f32) -> bool {
        let ticked = self.fps.tick(delta_secs);
        if ticked {
            self.history.sample(
                self.fps.snapshot.fps,
                self.fps.snapshot.ms,
                self.vulkan.as_deref(),
            );
            self.pct_cache.refresh(&self.perf);
        }
        ticked
    }

    /// 切页折叠/点选/树形态变化（资源 Changed）：面板 pass 触发源之一。
    pub(in crate::overlay) fn changed(&self) -> bool {
        self.tool_state.is_changed() || self.selected.is_changed() || self.tree_state.is_changed()
    }

    /// 建工具窗口并按当前页分发内容（须在 begin/end pass 之间调用）；实体树页
    /// 的 Transform 拖改落进编辑队列。
    pub(in crate::overlay) fn show(&mut self, ctx: &egui::Context, window: &Window, ppp: f32) {
        let mut edit = None;
        ToolWindow {
            ctx,
            state: &mut self.tool_state,
        }
        .show(|body, page| match page {
            ToolPage::Shading => ShadingPage {
                mode: &mut self.mode,
            }
            .show(body),
            ToolPage::Culling => CullingPage {
                cull_settings: &mut self.cull_settings,
                cull_diag: &self.cull_diag,
                occlusion_settings: &mut self.occlusion_settings,
                occlusion_diag: &self.occlusion_diag,
                lod_settings: &mut self.lod_settings,
                lod_diag: &self.lod_diag,
                indirect_stats: &self.indirect_stats,
            }
            .show(body),
            ToolPage::Pipeline => PipelinePage {
                shadow: &mut self.shadow_settings,
                bloom: &mut self.bloom_settings,
                smaa: &mut self.smaa_settings,
            }
            .show(body),
            ToolPage::Sky => SkyPage {
                sky: &mut self.sky_settings,
            }
            .show(body),
            ToolPage::Ibl => IblPage {
                ibl: &mut self.ibl_settings,
            }
            .show(body),
            ToolPage::Ssr => SsrPage {
                reflection: &mut self.reflection_settings,
            }
            .show(body),
            ToolPage::Gi => GiPage {
                gi: &mut self.gi_settings,
                ssao: &mut self.ssao_settings,
            }
            .show(body),
            ToolPage::Color => ColorPage {
                settings: &mut self.color_scope_settings,
                reader: &mut self.color_scope_reader,
                targets: self.color_scope_targets.as_deref(),
                vulkan: self.vulkan.as_deref(),
                bloom: &mut self.bloom_settings,
                exposure: &mut self.exposure_settings,
                mode: *self.mode,
                state: &mut self.color_page,
            }
            .show(body),
            ToolPage::FrameStats => FrameStatsPage {
                fps: self.fps.snapshot,
                window,
                ppp,
                stats: &self.stats,
                pct: &self.pct_cache,
                workload: &self.workload,
                image_cache: &self.image_cache,
                mesh_pool: &self.mesh_pool,
                chunks: &self.chunks,
            }
            .show(body),
            ToolPage::Monitor => MonitorPage {
                history: &self.history,
                fps: self.fps.snapshot,
                mesh_pool: &self.mesh_pool,
                image_cache: &self.image_cache,
                frame_sync: &mut self.frame_sync,
            }
            .show(body),
            ToolPage::EntityTree => {
                edit = EntityTreePage {
                    selected: &mut self.selected,
                    state: &mut self.tree_state,
                    details: &self.details,
                    previews: &mut self.previews,
                    drag: &mut self.drag_cache,
                }
                .show(body);
            }
        });
        if let Some(edit) = edit {
            self.edit_queue.0.push(edit);
        }
    }
}
