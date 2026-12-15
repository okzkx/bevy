//! overlay 业务——工具窗口：全部调试 UI 合并成一个窗口，左侧分组导航、
//! 右侧当前页内容。窗口默认展开在左上角，F1 显隐、F2 回渲染管线总览；坐标轴
//! 指示器不进本窗口，永远显示（[`crate::overlay::widgets::axis_gizmo`]）。
//!
//! 加新页 = 本目录独立 rs 文件写页面 struct（`show(self, ui)` 只画内容，不建窗口）、
//! [`ToolPage`] 加一项并挂进 [`GROUPS`]、[`ToolWindowParams::show`] 的页面分发加
//! 一个分支（页面读写的资源进 [`ToolWindowParams`] 束）。
//!
//! 与框架的接口：framework pass 每帧调 [`ToolWindowParams::tick_snapshot`]
//!（节拍底座）、以 [`ToolWindowParams::changed`] 计入面板触发集、在 begin/end
//! pass 之间调 [`ToolWindowParams::show`]；资源由 [`insert_tool_window_resources`]
//! 在 Startup 落地。UI 状态（页/分组/可见/位置/尺寸）由 [`saved_ui_state`] 落
//! `.temp/tool_window_ui.json`，渲染设置不持久化。

pub(super) mod camera;
pub(super) mod color_scope;
pub(super) mod culling;
pub(super) mod direct_light;
pub(super) mod entity_tree;
pub(super) mod frame_stats;
pub(super) mod gi;
pub(super) mod monitor;
pub(super) mod pipeline_overview;
pub(super) mod post;
pub(super) mod ray_tracing;
pub(super) mod saved_ui_state;
pub(super) mod shading;
pub(super) mod shadow;
pub(super) mod sky;
pub(super) mod ssao;
pub(super) mod ssr;

use bevy::{ecs::system::SystemParam, light::DirectionalLight, prelude::*};

use crate::overlay::widgets::axis_gizmo::AxisGizmoSettings;
use crate::render::{
    AutoWbState, BloomSettings, ColorGradingSettings, ColorScopeReader, ColorScopeSettings,
    Context, CullDiagnostics, CullSettings, ExposureSettings, FrameSyncSettings, FrameTrace, GiGpu,
    GiSettings, IblSettings, ImageCache, IndirectStats, LodDiagnostics, LodSettings, MeshPool,
    MonitorHistory, OcclusionDiagnostics, OcclusionSettings, PerfLedger, PostGpu,
    RayTracingSettings, ReflectionSettings, RenderMode, ShadowGpu, ShadowSettings, SkySettings,
    SmaaSettings, SsaoSettings, TodGradeState,
};
use crate::scene::{
    apply_sun_rotation, sun_rotation, CameraInputArbiter, CameraMotionSettings, CameraOrbit,
    SunOrbit, TransformEditQueue, WorkloadSettings,
};
use camera::CameraPage;
use color_scope::{ColorPage, ColorPageState};
mod grading;
use culling::CullingPage;
use direct_light::{DirectLightPage, DirectLightUiState};
use entity_tree::{
    EntityTreePage, EntityTreeState, SelectedDetails, SelectedEntity, TexturePreviewHandles,
    TextureThumbnails, TransformDragCache,
};
use frame_stats::{ChunkRows, FpsMeter, FrameStatsPage, PerfPanelCache, RendererStats};
use gi::GiPage;
use monitor::MonitorPage;
use pipeline_overview::{PipelinePage, PipelinePageState};
use post::PostPage;
use ray_tracing::RayTracingPage;
use shading::ShadingPage;
use shadow::ShadowPage;
use sky::SkyPage;
use ssao::SsaoPage;
use ssr::SsrPage;

/// 工具窗口的页面（导航顺序见 [`GROUPS`]）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(in crate::overlay) enum ToolPage {
    Pipeline,
    RayTracing,
    Culling,
    Shadow,
    Shading,
    Gi,
    Ssao,
    Sky,
    DirectLight,
    Color,
    Ssr,
    Post,
    FrameStats,
    Monitor,
    Camera,
    EntityTree,
}

impl ToolPage {
    fn title(self) -> &'static str {
        match self {
            Self::Pipeline => "渲染管线",
            Self::RayTracing => "光线求交",
            Self::Culling => "剔除与 LOD",
            Self::Shadow => "阴影",
            Self::Shading => "着色模式",
            Self::Gi => "全局光照（IBL / GI）",
            Self::Ssao => "环境光遮蔽 SSAO",
            Self::Sky => "程序化天空盒",
            Self::DirectLight => "直接光方向",
            Self::Color => "颜色校验",
            Self::Ssr => "屏幕空间反射",
            Self::Post => "后处理",
            Self::FrameStats => "帧统计",
            Self::Monitor => "持续监控",
            Self::Camera => "相机控制",
            Self::EntityTree => "实体层级树",
        }
    }

    /// 落盘用的稳定键（改中文标题不影响恢复；旧 `"ibl"` 键兼容跳到合并页）。
    fn persist_key(self) -> &'static str {
        match self {
            Self::Pipeline => "pipeline",
            Self::RayTracing => "ray_tracing",
            Self::Culling => "culling",
            Self::Shadow => "shadow",
            Self::Shading => "shading",
            Self::Gi => "gi",
            Self::Ssao => "ssao",
            Self::Sky => "sky",
            Self::DirectLight => "direct_light",
            Self::Color => "color",
            Self::Ssr => "ssr",
            Self::Post => "post",
            Self::FrameStats => "frame_stats",
            Self::Monitor => "monitor",
            Self::Camera => "camera",
            Self::EntityTree => "entity_tree",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "pipeline" => Self::Pipeline,
            "ray_tracing" => Self::RayTracing,
            "culling" => Self::Culling,
            "shadow" => Self::Shadow,
            "shading" => Self::Shading,
            "gi" | "ibl" => Self::Gi,
            "ssao" => Self::Ssao,
            "sky" => Self::Sky,
            "direct_light" => Self::DirectLight,
            "color" => Self::Color,
            "ssr" => Self::Ssr,
            "post" => Self::Post,
            "frame_stats" => Self::FrameStats,
            "monitor" => Self::Monitor,
            "camera" => Self::Camera,
            "entity_tree" => Self::EntityTree,
            _ => return None,
        })
    }
}

/// 导航分组：(组名, 组内页面)，按显示顺序；渲染功能组按链上段序排。
const GROUPS: &[(&str, &[ToolPage])] = &[
    ("管线", &[ToolPage::Pipeline]),
    (
        "渲染功能",
        &[
            ToolPage::RayTracing,
            ToolPage::Culling,
            ToolPage::Shadow,
            ToolPage::Shading,
            ToolPage::Gi,
            ToolPage::Ssao,
            ToolPage::Sky,
            ToolPage::DirectLight,
            ToolPage::Color,
            ToolPage::Ssr,
            ToolPage::Post,
        ],
    ),
    ("性能", &[ToolPage::FrameStats, ToolPage::Monitor]),
    ("场景", &[ToolPage::Camera, ToolPage::EntityTree]),
];

/// 工具窗口的导航状态：当前页、各分组折叠态、显隐与上次落盘的窗口几何。
#[derive(Resource)]
pub(in crate::overlay) struct ToolWindowState {
    page: ToolPage,
    group_open: [bool; GROUPS.len()],
    /// F1 显隐；隐藏时 framework pass 仍跑，但本窗口不建。
    visible: bool,
    /// 上次落盘/上次观察到窗口位置与尺寸（points）。
    saved_pos: [f32; 2],
    saved_size: [f32; 2],
    dirty: bool,
    last_save: Option<std::time::Instant>,
}

impl Default for ToolWindowState {
    fn default() -> Self {
        Self {
            page: ToolPage::Pipeline,
            group_open: [true; GROUPS.len()],
            visible: true,
            saved_pos: [12.0, 12.0],
            saved_size: [900.0, 640.0],
            dirty: false,
            last_save: None,
        }
    }
}

impl ToolWindowState {
    /// 启动时读回上次的 UI 状态；文件缺失/损坏就用默认值。
    fn loaded() -> Self {
        let mut state = Self::default();
        if let Some(saved) = saved_ui_state::load() {
            state.page = saved.page;
            for (slot, open) in state.group_open.iter_mut().zip(saved.group_open) {
                *slot = open;
            }
            state.visible = saved.visible;
            state.saved_pos = saved.pos;
            state.saved_size = saved.size;
        }
        state
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// 窗口几何变化 → 记脏；尺寸按最小尺寸夹住，避免把折叠态写坏。
    fn note_rect(&mut self, rect: egui::Rect) {
        let pos = [rect.min.x, rect.min.y];
        let size = [rect.width().max(420.0), rect.height().max(240.0)];
        let pos_changed =
            (pos[0] - self.saved_pos[0]).abs() > 0.5 || (pos[1] - self.saved_pos[1]).abs() > 0.5;
        let size_changed = (size[0] - self.saved_size[0]).abs() > 0.5
            || (size[1] - self.saved_size[1]).abs() > 0.5;
        if pos_changed {
            self.saved_pos = pos;
            self.dirty = true;
        }
        if size_changed {
            self.saved_size = size;
            self.dirty = true;
        }
    }

    fn save_now(&mut self) {
        saved_ui_state::save(
            self.page.persist_key(),
            &self.group_open,
            self.visible,
            self.saved_pos,
            self.saved_size,
        );
        self.dirty = false;
        self.last_save = Some(std::time::Instant::now());
    }

    /// 变更后节流保存（~400 ms），拖拽/改尺寸期间不每帧写盘。
    fn maybe_save(&mut self) {
        if !self.dirty {
            return;
        }
        let due = self
            .last_save
            .is_none_or(|last| last.elapsed() >= std::time::Duration::from_millis(400));
        if due {
            self.save_now();
        }
    }
}

/// `run_if` 门控：仅当工具窗口可见且当前停留在实体层级树页时返回 `true`，
/// 避免隐藏或停留在其他页时每帧运行 `&mut World` 独占采集与全树重建。
pub(in crate::overlay) fn entity_tree_page_active(tool: Option<Res<ToolWindowState>>) -> bool {
    tool.is_some_and(|s| s.visible && s.page == ToolPage::EntityTree)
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
    /// 画窗口与左导航，返回（闭包请求跳转到的页, 窗口 rect）。
    fn show(
        self,
        title: &str,
        page_ui: impl FnOnce(&mut egui::Ui, ToolPage) -> ToolPage,
    ) -> (ToolPage, Option<egui::Rect>) {
        let Self { ctx, state } = self;
        let mut target = state.page;
        let response = egui::Window::new(title)
            .id(egui::Id::new("工具窗口"))
            .default_open(true)
            .default_pos(egui::pos2(state.saved_pos[0], state.saved_pos[1]))
            .default_size(egui::vec2(state.saved_size[0], state.saved_size[1]))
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
                            // 限定页面的可视高度，内容超出时出现滚动区；
                            // 不设上限时竖直 Ui 会把内容撑开、窗口只裁剪不滚动。
                            .max_height(height - 40.0)
                            .show(ui, |ui| target = page_ui(ui, state.page));
                    });
                });
            });
        (target, response.map(|response| response.response.rect))
    }
}

/// 导航树：分组标题点击折叠/展开，页面项点击切页，当前页高亮。
fn show_nav(ui: &mut egui::Ui, state: &mut ToolWindowState) {
    for (i, (group, pages)) in GROUPS.iter().enumerate() {
        let open = state.group_open[i];
        let arrow = if open { "▼" } else { "▶" };
        if ui
            .selectable_label(
                false,
                egui::RichText::new(format!("{arrow} {group}")).strong(),
            )
            .clicked()
        {
            state.group_open[i] = !open;
            state.mark_dirty();
        }
        if !state.group_open[i] {
            continue;
        }
        ui.indent(group, |ui| {
            for &page in *pages {
                let resp = ui.selectable_label(state.page == page, page.title());
                if resp.clicked() {
                    state.page = page;
                    state.mark_dirty();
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
    commands.insert_resource(ToolWindowState::loaded());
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
    // 管线总览：子行折叠态
    commands.insert_resource(PipelinePageState::default());
    // 直接光方向页：跨帧「应用到全部」勾选 + 光方向辅助盘显隐（内存态）
    commands.insert_resource(DirectLightUiState::default());
    commands.insert_resource(AxisGizmoSettings::default());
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
    cull_diag: ResMut<'w, CullDiagnostics>,
    occlusion_settings: ResMut<'w, OcclusionSettings>,
    occlusion_diag: Res<'w, OcclusionDiagnostics>,
    lod_settings: ResMut<'w, LodSettings>,
    lod_diag: Res<'w, LodDiagnostics>,
    indirect_stats: Res<'w, IndirectStats>,
    /// chunk 盘点（块数与成员总数计量行）
    chunks: ChunkRows<'w, 's>,
    /// 帧样本账（分位数/显存/注入读数）
    perf: Res<'w, PerfLedger>,
    /// 每帧管线链状态（draw_frame 覆盖写，只读展示）
    frame_trace: Res<'w, FrameTrace>,
    /// 管线总览子行折叠态
    pipeline_page: ResMut<'w, PipelinePageState>,
    /// 帧率同步开关与刷新率读数（checkbox 写，apply_frame_sync 读）
    frame_sync: ResMut<'w, FrameSyncSettings>,
    image_cache: Res<'w, ImageCache>,
    mesh_pool: Res<'w, MeshPool>,
    workload: Res<'w, WorkloadSettings>,
    shadow_settings: ResMut<'w, ShadowSettings>,
    shadow_gpu: Option<Res<'w, ShadowGpu>>,
    bloom_settings: ResMut<'w, BloomSettings>,
    smaa_settings: ResMut<'w, SmaaSettings>,
    sky_settings: ResMut<'w, SkySettings>,
    ibl_settings: ResMut<'w, IblSettings>,
    /// 光线求交：能力未初始化时资源缺席，页面显"未就绪"
    ray_tracing_settings: Option<ResMut<'w, RayTracingSettings>>,
    /// 表面缓存：开关/视图/形态/播种/整理（draw_frame 读，BRP gi_set 同源）
    gi_settings: ResMut<'w, GiSettings>,
    gi_gpu: Option<Res<'w, GiGpu>>,
    /// 环境光遮蔽：独立页，与 BRP ssao_set 同源
    ssao_settings: ResMut<'w, SsaoSettings>,
    /// 屏幕空间反射：独立页，与 BRP ssr_set 同源
    reflection_settings: ResMut<'w, ReflectionSettings>,
    /// 颜色校验：开关/曝光/热力图（只读消费 Last 阶段刷新快照）
    color_scope_settings: ResMut<'w, ColorScopeSettings>,
    color_scope_reader: Res<'w, ColorScopeReader>,
    post_gpu: Option<Res<'w, PostGpu>>,
    /// 曝光（自动眼适应；颜色页直写）
    exposure_settings: ResMut<'w, ExposureSettings>,
    /// 颜色页跨帧纹理
    color_page: ResMut<'w, ColorPageState>,
    /// 显示域校色（面板直写，BRP color_grading_* 同源）
    grading_settings: ResMut<'w, ColorGradingSettings>,
    /// TOD 当前插值结果（只读）
    tod_grade: Res<'w, TodGradeState>,
    /// 自动白平衡现状（只读）
    auto_wb: Res<'w, AutoWbState>,
    /// 直接光方向：日光实体与位姿（面板写回与中键拖拽、BRP sun_set 同源）
    lights: Query<
        'w,
        's,
        (
            Entity,
            &'static mut SunOrbit,
            &'static mut Transform,
            &'static mut DirectionalLight,
        ),
    >,
    /// 直接光页跨帧 UI 状态（「应用到全部方向光」勾选）
    direct_light_ui: ResMut<'w, DirectLightUiState>,
    /// 坐标轴指示器开关（相机盘 + 光方向辅助盘；内存态）
    light_gizmo: ResMut<'w, AxisGizmoSettings>,
    /// 相机控制设置与双源输入仲裁态（相机控制页读写）
    camera_motion: ResMut<'w, CameraMotionSettings>,
    camera_arbiter: Res<'w, CameraInputArbiter>,
    camera_orbits: Query<'w, 's, &'static CameraOrbit, With<Camera>>,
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

    /// 切页折叠/点选/显隐/树形态变化或颜色页快照更新（资源 Changed）：面板 pass 触发源之一。
    pub(in crate::overlay) fn changed(&self) -> bool {
        self.tool_state.is_changed()
            || self.selected.is_changed()
            || self.tree_state.is_changed()
            || (self.tool_state.visible
                && self.tool_state.page == ToolPage::Color
                && self.color_scope_reader.is_changed())
    }

    /// 方向光实体姿态（`+Z` = 太阳方向）：恰好一盏方向光才给，多盏/空场景 = `None`
    ///（无单一姿态，灯盘不画）。与写回共用 [`sun_rotation`] 口径。
    pub(in crate::overlay) fn light_rotation(&mut self) -> Option<Quat> {
        let mut lights = self.lights.iter_mut();
        let (_, orbit, _, _) = lights.next()?;
        if lights.next().is_some() {
            return None;
        }
        Some(sun_rotation(&orbit))
    }

    /// 相机方向辅助盘是否显示（面板勾选；内存态）。
    pub(in crate::overlay) fn camera_gizmo_show(&self) -> bool {
        self.light_gizmo.show_camera
    }

    /// 光方向辅助盘是否显示（面板勾选；内存态）。
    pub(in crate::overlay) fn light_gizmo_show(&self) -> bool {
        self.light_gizmo.show_light
    }

    /// 建工具窗口并按当前页分发内容（须在 begin/end pass 之间调用）；实体树页
    /// 的 Transform 拖改落进编辑队列。F1 显隐、F2 回管线总览在本入口消费。
    pub(in crate::overlay) fn show(&mut self, ctx: &egui::Context, window: &Window, ppp: f32) {
        let toggle_visible =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F1));
        let open_pipeline =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F2));
        if toggle_visible {
            self.tool_state.visible = !self.tool_state.visible;
            self.tool_state.mark_dirty();
        }
        if open_pipeline {
            self.tool_state.page = ToolPage::Pipeline;
            self.tool_state.visible = true;
            self.tool_state.mark_dirty();
        }
        // 按需门控可见性链的异步诊断回读：仅当工具窗口打开且停留在剔除页时才触发 GPU→CPU 拷出与扫描。
        self.cull_diag.panel_active =
            self.tool_state.visible && self.tool_state.page == ToolPage::Culling;
        if !self.tool_state.visible {
            // 隐藏期间不再画窗口，但仍要把"刚按 F1 收起"这类状态落盘；
            // maybe_save 自带脏位与节流，避免每帧重写 JSON。
            self.tool_state.maybe_save();
            return;
        }

        let total_ms = self.perf.latest().map_or(0.0, |sample| sample.gpu_total_ms);
        let title = format!(
            "工具窗口 · 本帧 {} 段录制 · {:.2} ms",
            self.frame_trace.recorded_count(),
            total_ms,
        );
        let mut edit = None;
        let (target, rect) = ToolWindow {
            ctx,
            state: &mut self.tool_state,
        }
        .show(&title, |body, page| match page {
            ToolPage::Shading => {
                ShadingPage {
                    mode: &mut self.mode,
                }
                .show(body);
                page
            }
            ToolPage::Culling => {
                CullingPage {
                    cull_settings: &mut self.cull_settings,
                    cull_diag: &self.cull_diag,
                    occlusion_settings: &mut self.occlusion_settings,
                    occlusion_diag: &self.occlusion_diag,
                    lod_settings: &mut self.lod_settings,
                    lod_diag: &self.lod_diag,
                    indirect_stats: &self.indirect_stats,
                }
                .show(body);
                page
            }
            ToolPage::Pipeline => PipelinePage {
                trace: &self.frame_trace,
                perf: &self.perf,
                state: self.pipeline_page.as_mut(),
                mode: *self.mode,
                ibl: &mut self.ibl_settings,
                ray_tracing: self.ray_tracing_settings.as_deref_mut(),
                cull: &mut self.cull_settings,
                occlusion: &mut self.occlusion_settings,
                lod: &mut self.lod_settings,
                shadow: &mut self.shadow_settings,
                gi: &mut self.gi_settings,
                ssao: &mut self.ssao_settings,
                reflection: &mut self.reflection_settings,
                sky: &mut self.sky_settings,
                bloom: &mut self.bloom_settings,
                smaa: &mut self.smaa_settings,
                color_scope: &mut self.color_scope_settings,
            }
            .show(body),
            ToolPage::RayTracing => {
                RayTracingPage {
                    settings: self.ray_tracing_settings.as_deref_mut(),
                    trace: &self.frame_trace,
                }
                .show(body);
                page
            }
            ToolPage::Sky => {
                SkyPage {
                    sky: &mut self.sky_settings,
                }
                .show(body);
                page
            }
            ToolPage::DirectLight => {
                let mut count = 0usize;
                let mut first: Option<(Entity, SunOrbit, f32)> = None;
                for (entity, orbit, _, light) in &mut self.lights {
                    count += 1;
                    if first.is_none() {
                        first = Some((entity, *orbit, light.illuminance));
                    }
                }
                let first_entity = first.map(|(entity, _, _)| entity);
                let (orbit, illuminance) = first.map_or(
                    (
                        SunOrbit {
                            azimuth: 0.0,
                            elevation: 0.0,
                        },
                        1.0,
                    ),
                    |(_, orbit, illuminance)| (orbit, illuminance),
                );
                let edit = DirectLightPage {
                    light_count: count,
                    orbit,
                    illuminance,
                    tod_elevation_deg: self.tod_grade.elevation_deg,
                    keyframes: &self.grading_settings.tod.keyframes,
                    all_lights: &mut self.direct_light_ui.all_lights,
                    gizmo: &mut self.light_gizmo,
                }
                .show(body);
                if let Some(edit) = edit {
                    let target = direct_light::target_orbit(edit.azimuth_deg, edit.elevation_deg);
                    for (entity, mut orbit, mut transform, mut light) in &mut self.lights {
                        if !edit.all_lights && Some(entity) != first_entity {
                            continue;
                        }
                        *orbit = target;
                        apply_sun_rotation(&target, &mut transform);
                        light.illuminance = edit.illuminance;
                    }
                }
                page
            }
            ToolPage::Shadow => {
                ShadowPage {
                    shadow: &mut self.shadow_settings,
                    trace: &self.frame_trace,
                    perf: &self.perf,
                    snapshot: self.shadow_gpu.as_deref().map(ShadowGpu::ui_snapshot),
                }
                .show(body);
                page
            }
            ToolPage::Ssao => {
                SsaoPage {
                    ssao: &mut self.ssao_settings,
                    trace: &self.frame_trace,
                }
                .show(body);
                page
            }
            ToolPage::Ssr => {
                SsrPage {
                    reflection: &mut self.reflection_settings,
                }
                .show(body);
                page
            }
            ToolPage::Post => {
                PostPage {
                    bloom: &mut self.bloom_settings,
                    smaa: &mut self.smaa_settings,
                }
                .show(body);
                page
            }
            ToolPage::Gi => {
                GiPage {
                    ibl: &mut self.ibl_settings,
                    gi: &mut self.gi_settings,
                    trace: &self.frame_trace,
                    perf: &self.perf,
                    gi_snapshot: self.gi_gpu.as_deref().map(GiGpu::ui_snapshot),
                }
                .show(body);
                page
            }
            ToolPage::Color => {
                ColorPage {
                    settings: &mut self.color_scope_settings,
                    reader: &self.color_scope_reader,
                    post_gpu: self.post_gpu.as_deref(),
                    bloom: &mut self.bloom_settings,
                    exposure: &mut self.exposure_settings,
                    grading: &mut self.grading_settings,
                    tod: &self.tod_grade,
                    auto_wb: &self.auto_wb,
                    mode: *self.mode,
                    state: &mut self.color_page,
                }
                .show(body);
                page
            }
            ToolPage::FrameStats => {
                FrameStatsPage {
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
                .show(body);
                page
            }
            ToolPage::Monitor => {
                MonitorPage {
                    history: &self.history,
                    fps: self.fps.snapshot,
                    mesh_pool: &self.mesh_pool,
                    image_cache: &self.image_cache,
                    frame_sync: &mut self.frame_sync,
                }
                .show(body);
                page
            }
            ToolPage::Camera => {
                CameraPage {
                    settings: &mut self.camera_motion,
                    arbiter: &self.camera_arbiter,
                    orbit: self.camera_orbits.iter().next().copied(),
                    gizmo: &mut self.light_gizmo,
                }
                .show(body);
                page
            }
            ToolPage::EntityTree => {
                edit = EntityTreePage {
                    selected: &mut self.selected,
                    state: &mut self.tree_state,
                    details: &self.details,
                    previews: &mut self.previews,
                    drag: &mut self.drag_cache,
                }
                .show(body);
                page
            }
        });
        if target != self.tool_state.page {
            self.tool_state.page = target;
            self.tool_state.mark_dirty();
        }
        if let Some(rect) = rect {
            self.tool_state.note_rect(rect);
        }
        self.tool_state.maybe_save();
        if let Some(edit) = edit {
            self.edit_queue.0.push(edit);
        }
    }
}
