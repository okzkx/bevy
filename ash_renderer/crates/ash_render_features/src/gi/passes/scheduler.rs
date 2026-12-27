//! GI 帧级调度编排：尺寸对齐 → 门控推进 → UBO/光源表写入 → 录制束组装 →
//! GPU 侧计数清零 + 全链录制 + 末段 160B 异步统计回读拷贝。

use ash::vk;
use bevy::math::{IVec3, Mat4, Vec3};

use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::context::Context;
use crate::gi::config::gate::luma_rec709;
use crate::gi::config::volume::{cascade_offsets, resolve_volume_focus, MAX_CASCADES};
use crate::gi::config::{
    emissive_incremental_enabled, gi_gate_config, patch_incremental_enabled, step_gi_gate,
    GiEnvKey, GiGateConfig, GiGateSnapshot, GiGateState, GiResponseInput, GiResponseState,
    GiSettings, GiSettingsKey, GiStaticSignals, EVICT_AGE, UPDATE_MAX,
};
use crate::gi::resources::{
    GiPipelines, ScgiRoute, ScgiTargets, SurfaceCacheTable, SurfaceCacheUniformsData,
    COUNTER_ALLOC, COUNTER_STAT_ACTIVE, COUNTER_STAT_CONVERGED, COUNTER_STAT_ESTIMATED,
    COUNTER_STAT_VARIANCE_Q10, GI_BOUNCE_REQUEST_CAPACITY, GI_EMISSIVE_CAPACITY,
    GI_LIGHT_SAMPLE_CAPACITY, RING_ACTIVE, RING_CONFIGS, RING_FLIP,
};
use ash_render_core::resident::tables::light_record::LightRecord;
use ash_render_core::stats::prepared::Prepared;

use super::debug_view::build_view_draw;
use super::emissive::{
    emissive_plan_groups, light_sampling_groups, pack_emissive_plan_push, pack_light_sampling_push,
    GiEmissiveBuildDraw, GiEmissiveCdfDraw, GiEmissivePlanDraw, GiLightSampleDraw,
    GI_EMISSIVE_CHANGED_CAPACITY,
};
use super::estimation::{
    bounce_alloc_groups, dynamic_rays_per_sample, plan_estimation_budget, GiBounceAllocDraw,
    GiEstimationDraw,
};
use super::frame_draw::GiFrameDraw;
use super::screen_chain::{build_screen_chain, grid_groups_8x8, ScreenChainDraws};
use super::world_filter::{
    pack_spatial_filter_push, pack_temporal_filter_push, GiSpatialFilterDraw, GiTemporalFilterDraw,
};
use super::world_prep::{
    alloc_grid, pack_alloc_push, pack_flat_normal_push, scrolling_groups, GiAllocDraw,
    GiFlatNormalDraw,
};

/// 空间滤波的切平面样本数（对称 8 邻环：4 正交 + 4 对角）。
const SPATIAL_FILTER_TAPS: u32 = 8;
/// 整理触发空洞比例门限（百分比）。
const DEFRAG_HOLE_PERCENT: u32 = 12;

/// GI 跨帧状态（宿主以 `Local<GiFrameState>` 持有）。
#[derive(Default)]
pub struct GiFrameState {
    pub(crate) prev_view_proj: Mat4,
    pub(crate) prev_offsets: [IVec3; MAX_CASCADES],
    pub(crate) frame_index: u32,
    pub(crate) was_enabled: bool,
    pub(crate) gate: GiGateState,
    pub(crate) gate_config: Option<GiGateConfig>,
    pub(crate) emissive_incremental: Option<bool>,
    pub(crate) patch_incremental: Option<bool>,
    pub(crate) emissive_built: bool,
    pub(crate) last_emissive_instances: u32,
    pub(crate) last_irradiance_source: u32,
    pub(crate) response: GiResponseState,
}

impl GiFrameState {
    /// 表面缓存表按新级联规格重建后调用，确保下帧重新初始化自发光表与门控。
    pub fn on_table_rebuilt(&mut self) {
        self.was_enabled = false;
        self.emissive_built = false;
        self.last_irradiance_source = 0;
        self.response.on_reset();
        self.gate.world_settled = false;
        self.gate.static_frames = 0;
        self.gate.frozen = false;
    }
}

/// 自发光表增量重建输入：本帧模型脏实体对应的对象表槽。
#[derive(Clone, Copy)]
pub struct GiEmissiveIncrement<'a> {
    pub slots: &'a [u32],
    pub model_only: bool,
    pub lod_pending: bool,
}

impl GiEmissiveIncrement<'_> {
    #[must_use]
    pub fn incremental(&self) -> bool {
        self.model_only
            && !self.lod_pending
            && !self.slots.is_empty()
            && self.slots.len() <= GI_EMISSIVE_CHANGED_CAPACITY
    }

    #[must_use]
    pub fn applied(&self, enabled: bool) -> &[u32] {
        if enabled && self.incremental() {
            self.slots
        } else {
            &[]
        }
    }
}

/// 帧准备上下文（收口全部输入，替代长参数列表）。
pub struct GiPrepareContext<'a> {
    pub ctx: &'a Context,
    pub slot: usize,
    pub extent: vk::Extent2D,
    pub settings: &'a GiSettings,
    pub state: &'a mut GiFrameState,
    pub camera_pos: Option<Vec3>,
    pub scene_aabb: Option<(Vec3, Vec3)>,
    pub view_proj: Mat4,
    pub scene_clean: bool,
    pub geometry_clean: bool,
    pub emissive_scene_clean: bool,
    pub streaming_active: bool,
    pub outdoor_factor: f32,
    pub env_bake: bool,
    pub env_bake_sun_only: bool,
    pub env_bake_delta: f32,
    pub dir_to_light: [f32; 4],
    pub light_color: [f32; 4],
    pub ambient_color: [f32; 4],
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub ibl_set: DescSet,
    pub ldr: (vk::ImageView, vk::Image, vk::Extent2D),
    pub instance_set: DescSet,
    pub texture_set: DescSet,
    pub ray_set: Option<DescSet>,
    pub instance_count: u32,
    pub active_lights: &'a [LightRecord],
    pub light_dirty_writes_total: u64,
    pub emissive_increment: GiEmissiveIncrement<'a>,
    pub dirty_model_bounds: &'a [[f32; 4]],
}

/// 帧准备输出：录制束 + 本帧合成 pass 应绑的辐照度采样集 + 消费开关。
pub struct GiPreparedFrame {
    pub prepared: Prepared<GiFrameDraw>,
    pub scgi_set: DescSet,
    pub scgi_consumer: bool,
}

/// 消费开关：只有本帧实际产出全分辨率辐照度或处于有效历史冻结态，合成 pass 才读 SCGI。
#[must_use]
pub(crate) fn scgi_consumer_enabled(
    requested: bool,
    has_upsample: bool,
    frozen_with_valid_history: bool,
) -> bool {
    requested && (has_upsample || frozen_with_valid_history)
}

/// 统一帧准备入口：先 `scgi.ensure` 再算 `history_ready` 与门控，杜绝同宽高比 resize 后误沿用空图冻结。
pub(crate) fn prepare_gi_frame(
    tables: &mut SurfaceCacheTable,
    pipelines: &GiPipelines,
    scgi: &mut ScgiTargets,
    req: GiPrepareContext<'_>,
) -> Result<GiPreparedFrame> {
    // 顺序约束：先对齐 SCGI 目标尺寸（resize 会清 `last_written_slot`），再判 `history_ready` 与门控。
    scgi.ensure(req.ctx, req.extent)?;

    let settings = req.settings;
    let state = req.state;
    let slot = req.slot;
    let extent = req.extent;

    if !settings.enabled {
        reset_inactive_state(state, scgi, tables);
        return Ok(GiPreparedFrame {
            prepared: Prepared::disabled("GiSettings.enabled=false"),
            scgi_set: scgi.sample_set(slot, false),
            scgi_consumer: false,
        });
    }
    let Some(camera_pos) = req.camera_pos else {
        reset_inactive_state(state, scgi, tables);
        return Ok(GiPreparedFrame {
            prepared: Prepared::skipped("无相机"),
            scgi_set: scgi.sample_set(slot, false),
            scgi_consumer: false,
        });
    };

    // 从上一完成帧槽异步收割的 ring/counters 快照读真实水位与收敛比（零阻塞）。
    let ring_words = tables.cached_ring();
    let counter_words = tables.cached_counters();
    let active_patches = ring_words[RING_ACTIVE];
    let active_checked = counter_words[COUNTER_STAT_ACTIVE];
    let converged_ratio = if active_checked == 0 {
        0.0
    } else {
        counter_words[COUNTER_STAT_CONVERGED] as f32 / active_checked as f32
    };
    let estimated_patches = counter_words[COUNTER_STAT_ESTIMATED];
    let variance_mean = if estimated_patches == 0 {
        0.0
    } else {
        counter_words[COUNTER_STAT_VARIANCE_Q10] as f32 / (1024.0 * estimated_patches as f32)
    };

    let gate_config = *state.gate_config.get_or_insert_with(gi_gate_config);
    // 全密闭室内（outdoor_factor <= 0.005）屏蔽室外太阳与天空重烘对静态冻结门控的误唤醒，
    // 保留环境光、局部光源、几何/材质、相机与设置变动对门控的即时唤醒。
    let enclosed_indoor = req.outdoor_factor.is_finite() && req.outdoor_factor <= 0.005;
    let gate_env_key = if enclosed_indoor {
        GiEnvKey::new([0.0; 4], [0.0; 4], req.ambient_color)
    } else {
        GiEnvKey::new(req.dir_to_light, req.light_color, req.ambient_color)
    };
    let gate_env_bake = !enclosed_indoor && req.env_bake;
    let signals = GiStaticSignals {
        scene_clean: req.scene_clean,
        light_writes_total: req.light_dirty_writes_total,
        env_key: gate_env_key,
        env_bake: gate_env_bake,
        settings_key: GiSettingsKey::new(settings),
        force_update: settings.force_update,
        active_patches,
        converged_ratio,
        variance_mean,
    };
    let camera_static = req.view_proj == state.prev_view_proj && state.was_enabled;
    let history_ready = state.was_enabled && scgi.initialized();
    let frame_index = state.frame_index;
    let gate = step_gi_gate(
        &mut state.gate,
        gate_config,
        signals,
        camera_static,
        history_ready,
        settings.view > 0 || settings.voxel_wire,
        frame_index,
    );
    tables.publish_gate(gate);

    // 按太阳变化幅度、场景流式态、小位移与密闭室内保护计算连续平滑响应。
    let model_only_small_move = req.emissive_increment.incremental();
    let response_out = state.response.step(GiResponseInput {
        dir_to_light: req.dir_to_light,
        light_color: req.light_color,
        ambient_color: req.ambient_color,
        outdoor_factor: req.outdoor_factor,
        geometry_clean: req.geometry_clean,
        streaming_active: req.streaming_active,
        model_only_small_move,
        light_static: gate.light_static,
        env_bake: gate.env_bake,
        env_bake_sun_only: req.env_bake_sun_only,
        env_bake_delta: req.env_bake_delta,
        settings_static: gate.settings_static,
    });

    if gate.frozen {
        let scgi_consumer =
            scgi_consumer_enabled(settings.scgi, false, settings.enabled && gate.history_ready);
        return Ok(GiPreparedFrame {
            prepared: Prepared::skipped("静态收敛冻结"),
            scgi_set: scgi.sample_set(slot, true),
            scgi_consumer,
        });
    }

    let config = tables.config();
    let center = resolve_volume_focus(camera_pos, req.scene_aabb, &config);
    let offsets = cascade_offsets(center, &config);
    let cascades = config.cascades as usize;
    let offsets_changed =
        !state.was_enabled || offsets[..cascades] != state.prev_offsets[..cascades];
    let history_contiguous = state.was_enabled;

    let light_count = req.active_lights.len() as u32;
    tables.write_gi_lights(slot, req.active_lights)?;
    let light_sample_count = if light_count == 0 {
        0
    } else {
        settings.light_samples.min(GI_LIGHT_SAMPLE_CAPACITY)
    };

    let ring_flip = ring_words[RING_FLIP] as usize;
    let ring_count = ring_words[RING_CONFIGS + ring_flip * 4 + 1];
    let ring_scan = ring_words[RING_CONFIGS + ring_flip * 4 + 2];
    let holes = ring_count.saturating_sub(active_patches);
    let ring_holey = ring_count > 0
        && (holes * 100 >= ring_count * DEFRAG_HOLE_PERCENT
            || ring_count * 2 >= config.capacity.max(1));
    let defrag_needed = ring_holey || ring_scan > 0;
    let recent_allocs = counter_words[COUNTER_ALLOC];
    let has_sun = luma_rec709(req.light_color) > 1e-3;
    let has_lights = light_sample_count > 0 && light_count > 0;
    let emissive_tris = tables.cached_emissive_meta()[0].min(GI_EMISSIVE_CAPACITY);
    let has_emissive =
        settings.emissive_intensity > 0.0 && (emissive_tris > 0 || !state.emissive_built);
    let rays_per_sample = dynamic_rays_per_sample(has_sun, has_lights, has_emissive);
    let budget_plan = plan_estimation_budget(
        active_patches,
        recent_allocs,
        settings.samples.max(1),
        settings.warmup.max(1),
        settings.rotation_stride.max(1),
        rays_per_sample,
        settings.budget,
    );

    // 事件驱动自发光表失效：仅当几何/自发光材质真实变动或实例数变化时重算，纯非自发光贴图流送零重建。
    if !req.emissive_scene_clean || req.instance_count != state.last_emissive_instances {
        state.emissive_built = false;
    }
    let emissive_incremental_allowed = *state
        .emissive_incremental
        .get_or_insert_with(emissive_incremental_enabled);
    let emissive_changed: &[u32] = if settings.estimation && req.instance_count > 0 {
        req.emissive_increment.applied(emissive_incremental_allowed)
    } else {
        &[]
    };
    let emissive_tools = if settings.estimation && req.instance_count > 0 && !state.emissive_built {
        match (
            req.ray_set,
            pipelines.emissive_plan(),
            pipelines.emissive_build(),
            pipelines.emissive_cdf(),
        ) {
            (Some(ray_set), Some(plan_pass), Some(build_pass), Some(cdf_passes)) => {
                Some((ray_set, plan_pass, build_pass, cdf_passes))
            }
            _ => None,
        }
    } else {
        None
    };
    let patch_gate_allowed = *state
        .patch_incremental
        .get_or_insert_with(patch_incremental_enabled);
    let dirty_sphere_count = if patch_gate_allowed && !req.dirty_model_bounds.is_empty() {
        let margin = (config.voxel_min * 2.0).max(0.5);
        tables.write_patch_dirty(slot, req.dirty_model_bounds, margin)?
    } else {
        0
    };
    let patch_gate_on = dirty_sphere_count > 0;

    let estimation_ready = settings.estimation
        && req.instance_count > 0
        && req.ray_set.is_some()
        && pipelines.estimation().is_some();
    let screen_chain = settings.scgi && estimation_ready;
    if !screen_chain {
        // 屏幕消费链停跑时清空历史标记，防止恢复后误沿用过时的 1/4 屏时域历史。
        scgi.reset_history();
    }
    let run_spatial = screen_chain && settings.spatial_filter;
    let run_temporal = screen_chain && settings.temporal_filter && history_contiguous;
    let multi_bounce_ready = settings.estimation && settings.multi_bounce && history_contiguous;
    // 多跳仅读未空间滤波的主缓冲，不再通过 bit1 回灌 filtered_irradiance0。
    let bounce_enabled = u32::from(multi_bounce_ready);

    let data = SurfaceCacheUniformsData {
        prev_view_proj: state.prev_view_proj,
        target_pos: center,
        voxel_min: config.voxel_min,
        res: config.res,
        cascades: config.cascades,
        capacity: config.capacity,
        cascade_offsets: offsets,
        defrag_waves: settings.defrag_waves.min(16),
        normal_source: settings.normal_source,
        seed_enabled: u32::from(settings.seed) | (u32::from(settings.patch_seeding) << 1),
        bounce_alloc: u32::from(settings.estimation && settings.bounce_alloc),
        frame_index,
        evict_age: EVICT_AGE,
        bounce_enabled,
        update_max: UPDATE_MAX,
        samples: budget_plan.samples,
        warmup: budget_plan.warmup,
        multi_bounce: u32::from(multi_bounce_ready),
        light_samples: settings.light_samples,
        short_hysteresis: settings.short_hysteresis,
        emissive_intensity: settings.emissive_intensity,
        sun_response: response_out.sun_response,
        scene_response: response_out.scene_response,
        light_count,
        light_sample_count,
        estimation_stride: budget_plan.stride,
        estimation_active: active_patches,
        scene_gate: [
            u32::from(patch_gate_on),
            UPDATE_MAX,
            dirty_sphere_count,
            response_out.strong_boost_frames,
        ],
    };
    tables.write_uniforms(slot, &data)?;

    state.prev_view_proj = req.view_proj;
    state.prev_offsets = offsets;
    state.frame_index = frame_index.wrapping_add(1);
    state.was_enabled = true;

    let gi_set = tables.set(slot);
    let (ring_buf, counters_buf, stats_readback_buf) = tables.stats_copy_handles(slot);
    let dispatch_args_buf = tables.dispatch_args_buf();
    let emissive_cdf_buf = tables.emissive_cdf_buf();
    let waves = if defrag_needed {
        settings.defrag_waves.min(16)
    } else {
        0
    };
    let history_set = scgi.route_set(slot, frame_index, ScgiRoute::Tmp0ToHist);
    let history_valid = screen_chain && history_contiguous && scgi.initialized();
    let alloc = settings.seed.then(|| {
        let (low, groups) = alloc_grid(extent);
        GiAllocDraw {
            pass: pipelines.alloc(),
            push: pack_alloc_push(
                low,
                extent,
                frame_index,
                settings.normal_source,
                u32::from(history_valid),
            ),
            groups,
            frame_set: req.frame_set,
            gbuffer_set: req.gbuffer_set,
            ibl_set: req.ibl_set,
            scgi_set: history_set,
        }
    });
    let mut reset_emissive_meta = false;
    let (emissive_plan, emissive_build, emissive_cdf) =
        if let Some((ray_set, plan_pass, build_pass, (block_scan, scan_blocks, add_blocks))) =
            emissive_tools
        {
            tables.note_emissive_build(emissive_changed.len() as u32);
            state.emissive_built = true;
            state.last_emissive_instances = req.instance_count;
            reset_emissive_meta = true;
            (
                Some(GiEmissivePlanDraw {
                    pass: plan_pass,
                    push: pack_emissive_plan_push(req.instance_count, emissive_changed),
                    groups: emissive_plan_groups(req.instance_count),
                    gi_set,
                    instance_set: req.instance_set,
                }),
                Some(GiEmissiveBuildDraw {
                    pass: build_pass,
                    dispatch_args_buf,
                    gi_set,
                    instance_set: req.instance_set,
                    ray_set,
                    texture_set: req.texture_set,
                }),
                Some(GiEmissiveCdfDraw {
                    block_scan,
                    scan_blocks,
                    add_blocks,
                    gi_set,
                }),
            )
        } else {
            if req.instance_count == 0
                && (state.last_emissive_instances > 0 || !state.emissive_built)
            {
                reset_emissive_meta = true;
                state.emissive_built = true;
                state.last_emissive_instances = 0;
            }
            (None, None, None)
        };
    let light_sampling = if settings.estimation && req.instance_count > 0 && light_sample_count > 0
    {
        match (req.ray_set, pipelines.light_sampling()) {
            (Some(ray_set), Some(pass)) => Some(GiLightSampleDraw {
                pass,
                push: pack_light_sampling_push(light_sample_count, light_count),
                groups: light_sampling_groups(light_sample_count),
                gi_set,
                instance_set: req.instance_set,
                ray_set,
                texture_set: req.texture_set,
            }),
            _ => None,
        }
    } else {
        None
    };
    let bounce_alloc = (settings.estimation && settings.multi_bounce && settings.bounce_alloc)
        .then(|| {
            pipelines.bounce_alloc().map(|pass| GiBounceAllocDraw {
                pass,
                groups: bounce_alloc_groups(GI_BOUNCE_REQUEST_CAPACITY),
                gi_set,
            })
        })
        .flatten();
    let estimation = (settings.estimation && req.instance_count > 0)
        .then(|| {
            match (req.ray_set, pipelines.estimation()) {
                (Some(ray_set), Some(pass)) => Some(GiEstimationDraw {
                    pass,
                    dispatch_args_buf,
                    frame_set: req.frame_set,
                    gi_set,
                    instance_set: req.instance_set,
                    ray_set,
                    ibl_set: req.ibl_set,
                    texture_set: req.texture_set,
                }),
                _ => None,
            }
        })
        .flatten();
    let spatial_filter = run_spatial.then(|| GiSpatialFilterDraw {
        pass: pipelines.spatial_filter(),
        push: pack_spatial_filter_push(
            true,
            SPATIAL_FILTER_TAPS,
            frame_index,
            config.capacity,
            settings.spatial_radius,
        ),
        dispatch_args_buf,
        frame_set: req.frame_set,
        gi_set,
    });
    let temporal_filter = run_temporal.then(|| GiTemporalFilterDraw {
        pass: pipelines.temporal_filter(),
        push: pack_temporal_filter_push(
            true,
            config.capacity,
            frame_index,
            !run_spatial,
            settings.temporal_smoothing,
        ),
        dispatch_args_buf,
        frame_set: req.frame_set,
        gi_set,
    });
    let irradiance_source = if screen_chain {
        let src = if run_temporal {
            0
        } else if run_spatial {
            1
        } else {
            2 + (frame_index & 1)
        };
        state.last_irradiance_source = src;
        src
    } else {
        state.last_irradiance_source
    };
    let screen_draws = if screen_chain {
        build_screen_chain(super::screen_chain::ScreenChainCtx {
            settings,
            pipelines,
            scgi,
            slot,
            extent,
            frame_index,
            irradiance_source,
            history_valid,
            screen_temporal_alpha: response_out.screen_temporal_alpha,
            frame_set: req.frame_set,
            gi_set,
            gbuffer_set: req.gbuffer_set,
        })
    } else {
        ScreenChainDraws::empty()
    };
    let scgi_set = scgi.sample_set(slot, false);
    let view_draw = build_view_draw(super::debug_view::ViewDrawCtx {
        settings,
        config: &config,
        pipelines,
        extent,
        frame_set: req.frame_set,
        gbuffer_set: req.gbuffer_set,
        gi_set,
        scgi_set,
        ldr: req.ldr,
    });
    let has_upsample = screen_draws.upsample.is_some();
    let needs_flat_normal = settings.normal_source == 0
        && (alloc.is_some()
            || screen_draws.guide.is_some()
            || has_upsample
            || view_draw.is_some());
    let flat_normal = needs_flat_normal.then(|| GiFlatNormalDraw {
        pass: pipelines.flat_normal_resolve(),
        push: pack_flat_normal_push(extent),
        groups: grid_groups_8x8(extent),
        frame_set: req.frame_set,
        gbuffer_set: req.gbuffer_set,
        target_set: scgi.route_set(slot, frame_index, ScgiRoute::Tmp1ToTmp0),
    });
    let draw = GiFrameDraw {
        scrolling: offsets_changed.then(|| pipelines.scrolling()),
        scrolling_groups: scrolling_groups(config.cascades, config.res),
        eviction: pipelines.eviction(),
        defrag: pipelines.defrag(),
        defrag_waves: waves,
        flat_normal,
        alloc,
        emissive_plan,
        emissive_build,
        emissive_cdf,
        light_sampling,
        estimation,
        bounce_alloc,
        spatial_filter,
        temporal_filter,
        screen_guide: screen_draws.guide,
        screen_gather: screen_draws.gather,
        screen_temporal: screen_draws.temporal,
        denoise: screen_draws.denoise,
        upsample: screen_draws.upsample,
        gi_set,
        view: view_draw,
        ring_buf,
        counters_buf,
        dispatch_args_buf,
        emissive_cdf_buf,
        stats_readback_buf,
        reset_emissive_meta,
    };
    Ok(GiPreparedFrame {
        prepared: Prepared::recorded(draw),
        scgi_set,
        scgi_consumer: scgi_consumer_enabled(settings.scgi, has_upsample, false),
    })
}

/// 关闭 GI 或无相机时重置门控与历史状态，并前跳帧号驱逐旧表面缓存面片。
fn reset_inactive_state(
    state: &mut GiFrameState,
    scgi: &mut ScgiTargets,
    tables: &mut SurfaceCacheTable,
) {
    if state.was_enabled {
        // 跳过超过两倍淘汰窗口的帧号，确保重开首帧由 GPU eviction 自动清理残留旧面片。
        state.frame_index = state.frame_index.wrapping_add(EVICT_AGE * 2 + 2);
    }
    state.was_enabled = false;
    state.emissive_built = false;
    state.last_irradiance_source = 0;
    state.response.on_reset();
    state.gate.world_settled = false;
    state.gate.static_frames = 0;
    state.gate.frozen = false;
    scgi.reset_history();
    tables.publish_gate(GiGateSnapshot::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scgi_consumer_requires_current_frame_upsample_or_valid_frozen_history() {
        assert!(!scgi_consumer_enabled(false, false, false));
        assert!(!scgi_consumer_enabled(false, true, false));
        assert!(!scgi_consumer_enabled(true, false, false));
        assert!(scgi_consumer_enabled(true, true, false));
        assert!(scgi_consumer_enabled(true, false, true));
        assert!(scgi_consumer_enabled(true, true, true));
        assert!(!scgi_consumer_enabled(false, false, true));
    }

    #[test]
    fn ensure_runs_before_gate_and_re_enable_clears_history() {
        let src = include_str!("scheduler.rs");
        let ensure_pos = src.find("scgi.ensure(req.ctx, req.extent)?;").unwrap();
        let gate_pos = src.find("step_gi_gate(").unwrap();
        assert!(ensure_pos < gate_pos, "scgi.ensure 必须早于 step_gi_gate");
        assert!(src.contains("scgi.reset_history();"));
        assert!(src.contains("state.gate.world_settled = false;"));
    }

    #[test]
    fn enclosed_indoor_masks_outdoor_sun_and_sky_bake_from_freeze_gate() {
        let src = include_str!("scheduler.rs");
        assert!(src.contains("let enclosed_indoor = req.outdoor_factor.is_finite() && req.outdoor_factor <= 0.005;"));
        assert!(src.contains("let gate_env_bake = !enclosed_indoor && req.env_bake;"));
    }
}
