//! 工具窗口的参数束与 16 页统一分发入口（[`ToolWindowParams`]）。

use bevy::{ecs::system::SystemParam, light::DirectionalLight, prelude::*};

use crate::overlay::widgets::axis_gizmo::AxisGizmoSettings;
use crate::overlay::widgets::selection_pill::SelectionPill;
use crate::render::{
    AutoWbState, BloomSettings, ColorGradingSettings, ColorScopeReader, ColorScopeSettings,
    Context, CullDiagnostics, CullSettings, ExposureSettings, FrameSyncSettings, FrameTrace, GiGpu,
    GiSettings, IblSettings, ImageCache, IndirectStats, LightGizmoSettings, LightGizmoStats,
    LodDiagnostics, LodSettings, MeshPool, MonitorHistory, OcclusionDiagnostics, OcclusionSettings,
    OutlineSettings, OutlineStats, PerfLedger, PostGpu, RayTracingSettings, ReflectionSettings,
    RenderFeatureHost, RenderMode, ShaderReloadState, ShadowSettings, SkySettings, SmaaSettings,
    SsaoSettings, TodGradeState, shadow_port,
};
use crate::scene::{
    apply_sun_rotation, sun_rotation, CameraFocusRequest, CameraInputArbiter, CameraMotionSettings,
    CameraOrbit, MipStreamingStats, PickClickSettings, SelectedEntity, SelectionSource,
    StreamingLoadProgress, SunOrbit, TransformEditQueue, UploadBudgetSettings,
    VirtualCursorSettings, VirtualCursorState, WorkloadSettings,
};

use super::camera::CameraPage;
use super::chrome::ToolWindow;
use super::color::{ColorPage, ColorPageState};
use super::culling::CullingPage;
use super::direct_light::{self, DirectLightPage, DirectLightUiState};
use super::entity_tree::{
    EntityTreePage, EntityTreeState, SelectedDetails, TexturePreviewHandles, TransformDragCache,
};
use super::frame_stats::{ChunkRows, FpsMeter, FrameStatsPage, PerfPanelCache, RendererStats};
use super::gi::GiPage;
use super::monitor::MonitorPage;
use super::nav::ToolPage;
use super::pipeline_overview::{PipelinePage, PipelinePageState};
use super::post::PostPage;
use super::ray_tracing::RayTracingPage;
use super::shading::ShadingPage;
use super::shadow::ShadowPage;
use super::sky::SkyPage;
use super::ssao::SsaoPage;
use super::ssr::SsrPage;
use super::window_state::ToolWindowState;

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
    /// 着色器热重载运行态与手动触发入口（渲染管线页展示）
    shader_reload: ResMut<'w, ShaderReloadState>,
    /// 帧率同步开关与刷新率读数（checkbox 写，apply_frame_sync 读）
    frame_sync: ResMut<'w, FrameSyncSettings>,
    image_cache: Res<'w, ImageCache>,
    mesh_pool: Res<'w, MeshPool>,
    workload: Res<'w, WorkloadSettings>,
    shadow_settings: ResMut<'w, ShadowSettings>,
    feature_host: Option<Res<'w, RenderFeatureHost>>,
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
    /// 3D 光源 Gizmo 设置与最近帧统计（与 BRP 同源）
    light_gizmo_3d: ResMut<'w, LightGizmoSettings>,
    light_gizmo_stats: Res<'w, LightGizmoStats>,
    /// 选中物体描边设置与统计（与 BRP `outline_get`/`outline_set` 同源）
    outline_settings: ResMut<'w, OutlineSettings>,
    outline_stats: Res<'w, OutlineStats>,
    /// 点选联动设置（D4 是否点选自动切到实体树页）与相机聚焦请求（快捷键 `F` / 按钮同源）
    pick_settings: ResMut<'w, PickClickSettings>,
    focus_request: ResMut<'w, CameraFocusRequest>,
    /// 选中实体名称只读查表（供角落浮动条直接显示名称，不依赖实体树采集系统）
    entity_names: Query<'w, 's, &'static Name>,
    /// 相机控制设置与双源输入仲裁态（相机控制页读写）
    camera_motion: ResMut<'w, CameraMotionSettings>,
    camera_arbiter: Res<'w, CameraInputArbiter>,
    camera_orbits: Query<'w, 's, &'static CameraOrbit, With<Camera>>,
    /// 远程虚拟鼠标 2D 光标配置与只读状态（与 BRP 同源，相机控制页与前景绘制共用）
    virtual_cursor_settings: ResMut<'w, VirtualCursorSettings>,
    virtual_cursor_state: Res<'w, VirtualCursorState>,
    /// 流式场景进场进度、Mip 流送统计与每帧上传预算（持续监控页展示与开关）
    stream_progress: Res<'w, StreamingLoadProgress>,
    mip_stats: Res<'w, MipStreamingStats>,
    upload_budget: ResMut<'w, UploadBudgetSettings>,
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
                && self.tool_state.page == ToolPage::Pipeline
                && (self.shader_reload.is_changed()
                    || self.light_gizmo_3d.is_changed()
                    || self.outline_settings.is_changed()
                    || self.outline_stats.is_changed()))
            || (self.tool_state.visible
                && self.tool_state.page == ToolPage::DirectLight
                && (self.light_gizmo_3d.is_changed() || self.light_gizmo_stats.is_changed()))
            || (self.tool_state.visible
                && self.tool_state.page == ToolPage::EntityTree
                && (self.pick_settings.is_changed() || self.outline_settings.is_changed()))
            || (self.tool_state.visible
                && self.tool_state.page == ToolPage::Color
                && self.color_scope_reader.is_changed())
    }

    /// 方向光实体姿态（`+Z` = 太阳方向）：恰好一盏方向光才给，多盏/空场景 = `None`。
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

    /// 虚拟鼠标 2D 光标是否启用与缩放倍数（面板直写，BRP 同源）。
    pub(in crate::overlay) fn virtual_cursor_settings(&self) -> VirtualCursorSettings {
        *self.virtual_cursor_settings
    }

    /// 虚拟鼠标 2D 光标逐帧只读状态。
    pub(in crate::overlay) fn virtual_cursor_state(&self) -> &VirtualCursorState {
        &self.virtual_cursor_state
    }

    /// 光源 3D Gizmo 配置快照（供 `run_egui_pass` 门控 2D 徽标重绘）。
    pub(in crate::overlay) fn light_gizmo_3d_settings(&self) -> LightGizmoSettings {
        *self.light_gizmo_3d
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
        // 按需门控可见性链的异步诊断回读：仅当工具窗口停留在剔除页，或实体树页且选中了实体时才拷出。
        self.cull_diag.panel_active = self.tool_state.visible
            && (self.tool_state.page == ToolPage::Culling
                || (self.tool_state.page == ToolPage::EntityTree
                    && self.selected.entity().is_some()));

        // 非侵入式左下角选中浮动条（D4）：当有选中对象且工具窗口隐藏或未停留在实体树页时出现。
        if !self.selected.is_empty()
            && (!self.tool_state.visible || self.tool_state.page != ToolPage::EntityTree)
        {
            let pill_label = self.selected_pill_label();
            let action = SelectionPill {
                ctx,
                label: &pill_label,
            }
            .show();
            if action.open_entity_tree {
                self.tool_state.visible = true;
                self.tool_state.page = ToolPage::EntityTree;
                self.tool_state.mark_dirty();
                if let Some(entity) = self.selected.entity() {
                    self.tree_state.request_locate(entity);
                }
            }
            if action.focus_camera {
                self.focus_request.request();
            }
            if action.clear_selection {
                self.selected.clear(SelectionSource::EntityTree);
            }
        }

        if !self.tool_state.visible {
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
                shader_reload: &mut self.shader_reload,
                light_gizmo_3d: &mut self.light_gizmo_3d,
                outline: &mut self.outline_settings,
                outline_stats: *self.outline_stats,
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
                show_direct_light(
                    body,
                    &mut self.lights,
                    self.tod_grade.elevation_deg,
                    &self.grading_settings.tod.keyframes,
                    &mut self.direct_light_ui.all_lights,
                    &mut self.light_gizmo,
                    &mut self.light_gizmo_3d,
                    *self.light_gizmo_stats,
                );
                page
            }
            ToolPage::Shadow => {
                ShadowPage {
                    shadow: &mut self.shadow_settings,
                    trace: &self.frame_trace,
                    perf: &self.perf,
                    snapshot: self.feature_host.as_deref().and_then(shadow_port::ui_snapshot),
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
                    stream_progress: &self.stream_progress,
                    mip_stats: &self.mip_stats,
                    upload_budget: &mut self.upload_budget,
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
                    virtual_cursor: &mut self.virtual_cursor_settings,
                    virtual_cursor_state: &self.virtual_cursor_state,
                }
                .show(body);
                page
            }
            ToolPage::EntityTree => {
                edit = EntityTreePage {
                    selected: &mut self.selected,
                    pick_settings: &mut self.pick_settings,
                    outline: &mut self.outline_settings,
                    focus_request: &mut self.focus_request,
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

    fn selected_pill_label(&self) -> String {
        if let Some(entity) = self.selected.entity() {
            if let Ok(name) = self.entity_names.get(entity) {
                return format!("{} #{}", name.as_str(), entity.index());
            }
            return format!("实体 #{}", entity.index());
        }
        if let Some(slot) = self.selected.light_slot() {
            return format!("局部光源 槽 #{slot}");
        }
        "未选中".to_owned()
    }
}

#[expect(clippy::too_many_arguments, reason = "直接光页聚合日光查询与 2D/3D 光源辅助开关")]
fn show_direct_light(
    body: &mut egui::Ui,
    lights: &mut Query<
        (
            Entity,
            &'static mut SunOrbit,
            &'static mut Transform,
            &'static mut DirectionalLight,
        ),
    >,
    tod_elevation_deg: f32,
    keyframes: &[crate::render::post_config::TodKeyframe; 5],
    all_lights: &mut bool,
    gizmo: &mut AxisGizmoSettings,
    light_gizmo_3d: &mut LightGizmoSettings,
    light_gizmo_stats: LightGizmoStats,
) {
    let mut count = 0usize;
    let mut first: Option<(Entity, SunOrbit, f32)> = None;
    for (entity, orbit, _, light) in lights.iter_mut() {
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
        tod_elevation_deg,
        keyframes,
        all_lights,
        gizmo,
        light_gizmo_3d,
        light_gizmo_stats,
    }
    .show(body);
    if let Some(edit) = edit {
        let target = direct_light::target_orbit(edit.azimuth_deg, edit.elevation_deg);
        for (entity, mut orbit, mut transform, mut light) in lights.iter_mut() {
            if !edit.all_lights && Some(entity) != first_entity {
                continue;
            }
            *orbit = target;
            apply_sun_rotation(&target, &mut transform);
            light.illuminance = edit.illuminance;
        }
    }
}
