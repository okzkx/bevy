//! 后处理链运行时自治包：收拢 Bloom / Exposure / ColorScope / ColorGrading / SMAA /
//! PresentTonemap 共 10 个后链 GPU 资源，统一两阶段初始化、帧备料（`prepare`）、resize 与拆除顺序。

use ash::vk;
use bevy::prelude::Resource;

use ash_render_core::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::device::transfer::Uploader;
use ash_render_core::core::frame_pool::FramePool;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
use ash_render_core::error::Result;
use ash_render_core::resident::render_mode::RenderMode;
use ash_render_core::stats::prepared::SegmentOutcome;

use super::config::{
    build_color_grading_params, pack_bloom_params, pack_color_grading_params, pack_smaa_info,
    resolve_effective, AutoWbState, BloomSettings, ColorGradingSettings, ExposureSettings,
    SmaaSettings, TodGradeState,
};
use super::passes::{
    BloomFrameDraw, ColorScopeDraw, ColorScopePushParams, ExposureDraw, PostChainDraw,
    SmaaEdgeBlendDraw, SmaaNbDraw,
};
use super::resources::{
    BloomPipelines, BloomTargets, ColorGradingTargets, ColorScopeBindings, ColorScopePipelines,
    ColorScopeReader, ColorScopeTargets, ExposurePipelines, ExposureTargets,
    PresentTonemapPipeline, SmaaPipelines, SmaaTargets,
};

/// 后处理链初始化阶段 A 产物：建全部后链目标并交出 8 个 set 布局。
pub struct PostStage {
    bloom: BloomTargets,
    exposure: ExposureTargets,
    color_scope: ColorScopeTargets,
    grading: ColorGradingTargets,
    smaa: SmaaTargets,
}

impl PostStage {
    pub fn new(ctx: &Context, uploader: &mut Uploader, extent: vk::Extent2D) -> Result<Self> {
        let bloom = BloomTargets::new(ctx, extent)?;
        let exposure = ExposureTargets::new(ctx)?;
        let color_scope = ColorScopeTargets::new(ctx)?;
        let grading = ColorGradingTargets::new(ctx)?;
        let smaa = SmaaTargets::new(ctx, uploader, extent)?;
        Ok(Self {
            bloom,
            exposure,
            color_scope,
            grading,
            smaa,
        })
    }

    /// 供 `SetLayouts` 登记的 8 个后链 set 布局。
    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 8] {
        [
            self.bloom.tex_layout(),
            self.bloom.up_layout(),
            self.exposure.layouts()[0],
            self.exposure.layouts()[1],
            self.color_scope.layout(),
            self.grading.layout(),
            self.smaa.layout_a(),
            self.smaa.layout_b(),
        ]
    }

    /// 阶段 B：接入 `SetLayouts` 建全部后链管线，产出单资源 [`PostGpu`]。
    pub fn finish(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
    ) -> Result<PostGpu> {
        let tonemap = PresentTonemapPipeline::new(ctx, set_layouts, shaders)?;
        let bloom_pipelines = BloomPipelines::new(ctx, set_layouts, shaders)?;
        let exposure_pipelines = ExposurePipelines::new(ctx, set_layouts, shaders)?;
        let color_scope_pipelines = ColorScopePipelines::new(ctx, set_layouts, shaders)?;
        let smaa_pipelines = SmaaPipelines::new(ctx, set_layouts, shaders)?;
        Ok(PostGpu {
            tonemap,
            bloom_pipelines,
            exposure_pipelines,
            color_scope_pipelines,
            smaa_pipelines,
            bloom: self.bloom,
            exposure: self.exposure,
            color_scope: self.color_scope,
            grading: self.grading,
            smaa: self.smaa,
            auto_wb_meter_last: None,
            staged_user_once: false,
        })
    }
}

/// 帧备料输入：由 `driver/render_loop/prepare/post.rs` 打包传入 [`PostGpu::prepare`]。
pub struct PostPrepareInput<'a> {
    pub slot: usize,
    pub dt: f32,
    pub display_mode: RenderMode,
    pub hdr_view: vk::ImageView,
    pub gbuffer_sampled_set: DescSet,
    pub gbuffer_sampler: vk::Sampler,
    pub bloom: &'a BloomSettings,
    pub smaa: &'a SmaaSettings,
    pub exposure: &'a ExposureSettings,
    pub grading: &'a ColorGradingSettings,
    pub tod: &'a TodGradeState,
    pub auto_wb: &'a AutoWbState,
    pub color_scope: &'a mut super::config::ColorScopeSettings,
}

/// 后链各子段本帧自报追踪结论。
pub struct PostOutcomes {
    pub exposure: SegmentOutcome,
    pub bloom: SegmentOutcome,
    pub smaa: SegmentOutcome,
    pub color_scope: SegmentOutcome,
    pub tonemap: SegmentOutcome,
}

/// [`PostGpu::prepare`] 产物：整链录制束 + 各子段自报追踪结论。
pub struct PostPrepared {
    pub draw: PostChainDraw,
    pub outcomes: PostOutcomes,
}

/// 后处理链自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆五组管线，再拆五组目标与布局。
#[derive(Resource)]
pub struct PostGpu {
    tonemap: PresentTonemapPipeline,
    bloom_pipelines: BloomPipelines,
    exposure_pipelines: ExposurePipelines,
    color_scope_pipelines: ColorScopePipelines,
    smaa_pipelines: SmaaPipelines,
    bloom: BloomTargets,
    exposure: ExposureTargets,
    color_scope: ColorScopeTargets,
    grading: ColorGradingTargets,
    smaa: SmaaTargets,
    /// AutoWB 内部 8 Hz 节流测光时钟（不篡改用户 `ColorScopeSettings.enabled`）。
    auto_wb_meter_last: Option<std::time::Instant>,
    /// 本帧已编排的颜色校验是否来自用户显式 `once` 请求（供 `on_submitted` 透传，区分后台测光）。
    staged_user_once: bool,
}

impl RenderPackLifecycle for PostGpu {
    fn pack_name(&self) -> &'static str {
        "PostGpu"
    }

    fn tier(&self) -> RenderPackTier {
        // 零拷贝 HDR→LDR→Swapchain 基础呈现出口，直接共享 Bloom/Exposure 句柄并向黑板公布采样集。
        RenderPackTier::Base
    }

    fn resize_idle(&mut self, rc: &ResizeContext<'_>) -> Result<()> {
        self.bloom.rebuild_idle(rc.ctx, rc.extent)?;
        self.smaa.rebuild_idle(rc.ctx, rc.extent)?;
        // 失效缓存视图引用，防止窗口重建后驱动复用同数值 ImageView 句柄跳过重写。
        self.exposure.invalidate_bindings();
        self.color_scope.invalidate_bindings();
        Ok(())
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        self.tonemap.reload_if_affected(r)?;
        self.bloom_pipelines.reload_if_affected(r)?;
        self.exposure_pipelines.reload_if_affected(r)?;
        self.color_scope_pipelines.reload_if_affected(r)?;
        self.smaa_pipelines.reload_if_affected(r)
    }
}

impl PostGpu {
    /// 整场景卸载后复位自动曝光时域历史，避免上一场景的明暗适应惯性串味到新场景。
    pub fn on_scene_unloaded(&mut self) {
        self.exposure.reset_history();
    }

    /// 整链帧备料：单次计算校色参数 → 写入 4 份帧槽 UBO 与 HDR 绑定 → 组装 `PostChainDraw` 与子段追踪。
    ///
    /// # Errors
    /// 帧槽 UBO 写入、描述符更新或颜色校验槽越界。
    pub fn prepare(
        &mut self,
        ctx: &Context,
        mut input: PostPrepareInput<'_>,
    ) -> Result<PostPrepared> {
        let slot = input.slot;

        // 1. 单次计算校色参数（UBO 写入与颜色校验 B 域 EV / 线性白平衡复用同一份结果）
        let effective = resolve_effective(input.grading, input.tod);
        let grading_params =
            build_color_grading_params(input.grading, &effective, input.auto_wb.gain);
        let (scope_ev, scope_wb) = if grading_params.active > 0.5 {
            let s = grading_params.strength.clamp(0.0, 1.0);
            (
                grading_params.ev_log2,
                [
                    1.0 + (grading_params.wb_gain[0] - 1.0) * s,
                    1.0 + (grading_params.wb_gain[1] - 1.0) * s,
                    1.0 + (grading_params.wb_gain[2] - 1.0) * s,
                ],
            )
        } else {
            (0.0, [1.0; 3])
        };

        // 2. 写入 4 份帧槽 UBO + 更新曝光 HDR 描述符绑定
        self.bloom
            .ubo(slot)
            .write(0, &pack_bloom_params(&input.bloom.to_params_data()))?;

        let ldr_extent = self.smaa.ldr_extent();
        let smaa_info = pack_smaa_info(ldr_extent, input.smaa.enabled);
        self.smaa.info_mut(slot).write(0, &smaa_info)?;

        self.exposure.write_params(
            slot,
            &super::config::ExposureParamsData::from_settings(*input.exposure, input.dt),
        )?;
        self.grading
            .write(slot, &pack_color_grading_params(&grading_params))?;
        self.exposure.bind_hdr(ctx, slot, input.hdr_view)?;

        // 3. 组装各子段录制束与追踪结论
        let (exposure, exposure_outcome) = if input.display_mode == RenderMode::Lambert {
            (
                Some(ExposureDraw {
                    measure: self.exposure_pipelines.measure(),
                    adapt: self.exposure_pipelines.adapt(),
                    set: self.exposure.set(slot),
                    state_gpu: self.exposure.state_buffer(),
                    state_readback: self.exposure.readback_buffer(slot),
                    reset_state: self.exposure.is_reset_pending(),
                }),
                SegmentOutcome::Recorded,
            )
        } else {
            (None, SegmentOutcome::AutoSkipped("仅 Lambert 模式测光"))
        };
        let exposure_state_set = if exposure.is_some() {
            self.exposure.state_set(slot)
        } else {
            self.exposure.neutral_state_set()
        };

        let (bloom, bloom_outcome) = if input.bloom.enabled {
            (
                Some(BloomFrameDraw {
                    prefilter: self.bloom_pipelines.prefilter_rec(),
                    down: self.bloom_pipelines.down_rec(),
                    up: self.bloom_pipelines.up_rec(),
                    gbuffer_set: input.gbuffer_sampled_set,
                    down_sets: std::array::from_fn(|i| self.bloom.set_down(i + 1, slot)),
                    up_sets: std::array::from_fn(|i| self.bloom.set_up(i, slot)),
                    images_down: std::array::from_fn(|i| self.bloom.down_image(i)),
                    images_up: std::array::from_fn(|i| self.bloom.up_image(i)),
                    views_down: std::array::from_fn(|i| self.bloom.down_view(i)),
                    views_up: std::array::from_fn(|i| self.bloom.up_view(i)),
                    extents: std::array::from_fn(|i| self.bloom.level_extent(i)),
                }),
                SegmentOutcome::Recorded,
            )
        } else {
            (None, SegmentOutcome::Disabled("BloomSettings.enabled=false"))
        };

        let smaa_edge_blend = input.smaa.enabled.then(|| SmaaEdgeBlendDraw {
            edge: self.smaa_pipelines.edge_rec(),
            blend: self.smaa_pipelines.blend_rec(),
            edge_set: self.smaa.set_edge(slot),
            blend_set: self.smaa.set_blend(slot),
            edges_view: self.smaa.edges_view(slot),
            edges_image: self.smaa.edges_image(slot),
            blend_view: self.smaa.blend_view(slot),
            blend_image: self.smaa.blend_image(slot),
            extent: ldr_extent,
        });
        let smaa_nb = SmaaNbDraw {
            nb: self.smaa_pipelines.neighborhood_rec(),
            nb_set: self.smaa.set_nb(slot),
            ldr_view: self.smaa.ldr_view(slot),
            ldr_image: self.smaa.ldr_image(slot),
            ldr_extent,
        };
        let smaa_outcome = if input.smaa.enabled {
            SegmentOutcome::Recorded
        } else {
            SegmentOutcome::Disabled("SmaaSettings.enabled=false")
        };

        let (color_scope, color_scope_outcome) =
            self.prepare_color_scope(ctx, &mut input, scope_ev, scope_wb)?;

        let tonemap_outcome = if input.bloom.tonemap {
            SegmentOutcome::Recorded
        } else {
            SegmentOutcome::Disabled("tonemap 关（线性钳位）")
        };

        let bloom_up0_init =
            (bloom.is_none() && !self.bloom.is_up0_initialized()).then(|| self.bloom.up_image(0));
        let smaa_blend_init = (smaa_edge_blend.is_none() && !self.smaa.is_blend_initialized(slot))
            .then(|| self.smaa.blend_image(slot));

        Ok(PostPrepared {
            draw: PostChainDraw {
                tonemap: self.tonemap.rec(),
                bloom_params_set: self.bloom.params_set(slot),
                exposure_state_set,
                grading_set: self.grading.set(slot),
                exposure,
                bloom,
                bloom_up0_init,
                smaa_edge_blend,
                smaa_blend_init,
                smaa_nb,
                color_scope,
            },
            outcomes: PostOutcomes {
                exposure: exposure_outcome,
                bloom: bloom_outcome,
                smaa: smaa_outcome,
                color_scope: color_scope_outcome,
                tonemap: tonemap_outcome,
            },
        })
    }

    fn prepare_color_scope(
        &mut self,
        ctx: &Context,
        input: &mut PostPrepareInput<'_>,
        ev: f32,
        wb: [f32; 3],
    ) -> Result<(Option<ColorScopeDraw>, SegmentOutcome)> {
        self.staged_user_once = false;
        let chain_active = input.display_mode == RenderMode::Lambert && input.bloom.tonemap;
        let request_once = input.color_scope.once;
        // 室外开启 AutoWB 时以内部 8 Hz 节流触发只读测光，绝不改写用户 `ColorScopeSettings.enabled`。
        let auto_wb_needs_meter = chain_active
            && input.grading.enabled
            && input.grading.auto_wb.enabled
            && input.tod.outdoor_factor > 0.05;
        let auto_wb_due = if auto_wb_needs_meter && !input.color_scope.enabled && !request_once {
            let now = std::time::Instant::now();
            let due = self.auto_wb_meter_last.is_none_or(|last| {
                now.duration_since(last) >= std::time::Duration::from_millis(125)
            });
            if due {
                self.auto_wb_meter_last = Some(now);
            }
            due
        } else {
            false
        };
        if !(input.color_scope.enabled || request_once || auto_wb_due) {
            return Ok((
                None,
                SegmentOutcome::Disabled("ColorScopeSettings.enabled=false"),
            ));
        }
        if !chain_active {
            return Ok((None, SegmentOutcome::AutoSkipped("需 Lambert 且 tonemap 开")));
        }
        if request_once {
            input.color_scope.once = false;
            self.staged_user_once = true;
        }
        let slot = input.slot;
        let frame_index = self.color_scope.peek_frame_index(slot)?;
        let bindings = ColorScopeBindings {
            hdr: input.hdr_view,
            blit_sampler: input.gbuffer_sampler,
            bloom: self.bloom.up_view(0),
            bloom_sampler: self.bloom.sampler(),
            bloom_params: self.bloom.params_buffer(slot),
            exposure_state: self.exposure.state_buffer(),
            ldr: self.smaa.ldr_view(slot),
        };
        self.color_scope.bind_resources(ctx, slot, &bindings)?;
        Ok((
            Some(ColorScopeDraw::new(
                self.color_scope_pipelines.handles(),
                self.color_scope.set(slot),
                self.smaa.ldr_extent(),
                ColorScopePushParams {
                    frame_index: frame_index as u32,
                    ev,
                    wb,
                },
                self.color_scope.bins(slot).buffer(),
                self.color_scope.readback_buffer(slot),
            )),
            SegmentOutcome::Recorded,
        ))
    }

    /// 供 GI 调试视图与 `draw_frame` 取本槽 LDR 目标句柄与尺寸。
    pub fn ldr_target(&self, slot: usize) -> (vk::ImageView, vk::Image, vk::Extent2D) {
        (
            self.smaa.ldr_view(slot),
            self.smaa.ldr_image(slot),
            self.smaa.ldr_extent(),
        )
    }

    /// 供 `frame_dump` 与 GI 探针直接查询 LDR 尺寸与回读。
    #[must_use]
    pub fn smaa(&self) -> &SmaaTargets {
        &self.smaa
    }

    /// 颜色校验已正式提交的采样计数（尚无采样时为 0）。
    #[must_use]
    pub fn color_scope_frame_index(&self) -> u64 {
        self.color_scope.submitted_count()
    }

    /// 最近一次由用户显式 `once` 触发的采样计数（0 表示尚无用户 `once` 采样）。
    #[must_use]
    pub fn color_scope_user_once_count(&self) -> u64 {
        self.color_scope.last_user_once_count()
    }

    /// 颜色校验异步帧槽回读入口（经 `FramePool` fence 同步，零一次性回读分配）。
    ///
    /// # Errors
    /// fence 等待或镜像缓冲读失败。
    pub fn refresh_color_scope(
        &self,
        frames: &FramePool,
        reader: &mut ColorScopeReader,
        force: bool,
    ) -> Result<bool> {
        reader.refresh(frames, &self.color_scope, force)
    }

    /// 颜色校验非阻塞回读入口（仅在最新采样槽 fence 已 signaled 时拷出，供 AutoWB 后台测光零停顿复用）。
    ///
    /// # Errors
    /// fence 查询或镜像缓冲读失败。
    pub fn refresh_color_scope_if_ready(
        &self,
        frames: &FramePool,
        reader: &mut ColorScopeReader,
    ) -> Result<bool> {
        reader.refresh_if_ready(frames, &self.color_scope)
    }

    /// 仅在 `queue_submit` 成功后发布本槽后处理账本（Bloom/SMAA 布局、LDR 已提交、曝光与颜色校验）。
    pub fn on_submitted(&mut self, slot: usize, ran_exposure: bool, ran_color_scope: bool) {
        self.bloom.mark_up0_initialized();
        self.smaa.mark_slot_submitted(slot);
        if ran_exposure {
            self.exposure.mark_submitted(slot);
        }
        if ran_color_scope {
            self.color_scope.mark_submitted(slot, self.staged_user_once);
        }
        self.staged_user_once = false;
    }

    #[must_use]
    pub(crate) fn exposure(&self) -> &ExposureTargets {
        &self.exposure
    }

    #[must_use]
    pub(crate) fn color_scope(&self) -> &ColorScopeTargets {
        &self.color_scope
    }
}
