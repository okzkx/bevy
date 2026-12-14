//! GI 帧级调度编排：尺寸对齐 → 门控推进 → UBO/光源表写入 → 录制束组装 →
//! GPU 侧计数清零 + 全链录制 + 末段 144B 异步统计回读拷贝。

use ash::vk;
use bevy::math::{IVec3, Mat4, Vec3};

use crate::common::error::Result;
use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::device::context::Context;
use crate::render::passes::gi::config::volume::{cascade_offsets, MAX_CASCADES};
use crate::render::passes::gi::config::{
    emissive_incremental_enabled, gi_gate_config, patch_incremental_enabled, step_gi_gate,
    GiEnvKey, GiGateConfig, GiGateSnapshot, GiGateState, GiGateTier, GiSettings, GiSettingsKey,
    GiStaticSignals, EVICT_AGE, UPDATE_MAX,
};
use crate::render::passes::gi::resources::{
    GiPipelines, ScgiTargets, SurfaceCacheTable, SurfaceCacheUniformsData,
    GI_BOUNCE_REQUEST_CAPACITY, GI_LIGHT_SAMPLE_CAPACITY, GI_PATCH_DIRTY_CAPACITY, RING_ACTIVE,
    RING_CONFIGS, RING_FLIP,
};
use crate::render::passes::lighting::cluster::LightClusterTable;
use crate::render::resident::tables::instance_table::OBJECT_TABLE_CAPACITY;
use crate::render::resident::tables::light_record::LightRecord;
use crate::render::stats::frame_trace::Prepared;

use super::debug_view::{pack_view_push, pack_voxel_wire_push, GiViewDraw};
use super::emissive::{
    emissive_build_groups, emissive_build_groups_for, light_sampling_groups,
    pack_emissive_build_push, pack_light_sampling_push, GiEmissiveBuildDraw, GiLightSampleDraw,
    GI_EMISSIVE_CHANGED_CAPACITY,
};
use super::estimation::{
    bounce_alloc_groups, estimation_groups, plan_estimation_budget, GiBounceAllocDraw,
    GiEstimationDraw,
};
use super::frame_draw::GiFrameDraw;
use super::screen_chain::{
    pack_denoise_push, pack_screen_gather_push, pack_upsample_push, upsample_groups,
    GiDenoiseDraw, GiScreenGatherDraw, GiUpsampleDraw, DENOISE_STEPS,
};
use super::world_filter::{
    pack_spatial_filter_push, pack_temporal_filter_push, spatial_filter_groups,
    GiSpatialFilterDraw, GiTemporalFilterDraw,
};
use super::world_prep::{
    alloc_grid, eviction_groups, pack_alloc_push, scrolling_groups, GiAllocDraw,
};

/// 空间滤波的切平面样本数。
const SPATIAL_FILTER_TAPS: u32 = 4;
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
    pub view_proj: Mat4,
    pub scene_clean: bool,
    pub env_bake: bool,
    pub dir_to_light: [f32; 4],
    pub light_color: [f32; 4],
    pub ambient_color: [f32; 4],
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub ibl_set: DescSet,
    pub ldr: (vk::ImageView, vk::Image, vk::Extent2D),
    pub instance_set: DescSet,
    pub shadow_set: DescSet,
    pub texture_set: DescSet,
    pub ray_set: Option<DescSet>,
    pub instance_count: u32,
    pub lights: &'a LightClusterTable,
    pub emissive_increment: GiEmissiveIncrement<'a>,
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
    let Some(center) = req.camera_pos else {
        reset_inactive_state(state, scgi, tables);
        return Ok(GiPreparedFrame {
            prepared: Prepared::skipped("无相机"),
            scgi_set: scgi.sample_set(slot, false),
            scgi_consumer: false,
        });
    };

    let gate_config = *state.gate_config.get_or_insert_with(gi_gate_config);
    let signals = GiStaticSignals {
        scene_clean: req.scene_clean,
        light_writes_total: req.lights.light_dirty_writes_total(),
        env_key: GiEnvKey::new(req.dir_to_light, req.light_color, req.ambient_color),
        env_bake: req.env_bake,
        settings_key: GiSettingsKey::new(settings),
        force_update: settings.force_update,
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
    let offsets = cascade_offsets(center, &config);
    let cascades = config.cascades as usize;
    let offsets_changed =
        !state.was_enabled || offsets[..cascades] != state.prev_offsets[..cascades];
    let history_contiguous = state.was_enabled;
    let screen_only = gate.tier == GiGateTier::ScreenOnly && !offsets_changed;
    let world_side = !screen_only;

    let light_records: Vec<LightRecord> = if world_side {
        req.lights
            .active_light_slots()
            .into_iter()
            .filter_map(|s| req.lights.light_record(s))
            .collect()
    } else {
        Vec::new()
    };
    let light_count = light_records.len() as u32;
    if world_side {
        tables.write_gi_lights(slot, &light_records)?;
    }
    let light_sample_count = if light_count == 0 {
        0
    } else {
        settings.light_samples.min(GI_LIGHT_SAMPLE_CAPACITY)
    };

    // 从上一完成帧槽异步收割的 ring 快照读水位（零阻塞、零主机可见大表读取）。
    let ring_words = tables.cached_ring();
    let active_patches = ring_words[RING_ACTIVE];
    let ring_flip = ring_words[RING_FLIP] as usize;
    let ring_count = ring_words[RING_CONFIGS + ring_flip * 4 + 1];
    let holes = ring_count.saturating_sub(active_patches);
    let ring_holey = ring_count > 0
        && (holes * 100 >= ring_count * DEFRAG_HOLE_PERCENT
            || ring_count * 2 >= config.capacity.max(1));
    let budget_plan =
        plan_estimation_budget(active_patches, settings.samples.max(1), settings.budget);

    let emissive_incremental_allowed = *state
        .emissive_incremental
        .get_or_insert_with(emissive_incremental_enabled);
    let emissive_changed: &[u32] = if world_side && settings.estimation && req.instance_count > 0 {
        req.emissive_increment.applied(emissive_incremental_allowed)
    } else {
        &[]
    };
    let patch_gate_allowed = *state
        .patch_incremental
        .get_or_insert_with(patch_incremental_enabled);
    let patch_gate_on = patch_gate_allowed
        && settings.estimation
        && !emissive_changed.is_empty()
        && emissive_changed.len() <= GI_PATCH_DIRTY_CAPACITY as usize;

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
        bounce_enabled: u32::from(settings.estimation && settings.multi_bounce),
        update_max: UPDATE_MAX,
        samples: budget_plan.samples,
        warmup: settings.warmup.max(1),
        multi_bounce: u32::from(settings.estimation && settings.multi_bounce),
        light_samples: settings.light_samples,
        short_hysteresis: settings.short_hysteresis,
        emissive_intensity: settings.emissive_intensity,
        light_count,
        light_sample_count,
        estimation_stride: budget_plan.stride,
        estimation_active: active_patches,
        scene_gate: [
            u32::from(patch_gate_on),
            UPDATE_MAX,
            if patch_gate_on {
                emissive_changed.len() as u32
            } else {
                0
            },
            0,
        ],
    };
    tables.write_uniforms(slot, &data)?;

    state.prev_view_proj = req.view_proj;
    state.prev_offsets = offsets;
    state.frame_index = frame_index.wrapping_add(1);
    state.was_enabled = true;

    let gi_set = tables.set(slot);
    let (ring_buf, counters_buf, stats_readback_buf) = tables.stats_copy_handles(slot);
    let waves = if ring_holey {
        settings.defrag_waves.min(16)
    } else {
        0
    };
    let history_reverse = settings.denoise_passes % 2 == 1;
    let history_set = if history_reverse {
        scgi.set_reverse(slot)
    } else {
        scgi.set(slot)
    };
    let history_valid = u32::from(settings.scgi && scgi.initialized());
    let alloc = settings.seed.then(|| {
        let (low, groups) = alloc_grid(extent);
        GiAllocDraw {
            pass: pipelines.alloc(),
            push: pack_alloc_push(
                low,
                extent,
                frame_index,
                settings.normal_source,
                history_valid,
            ),
            groups,
            frame_set: req.frame_set,
            gbuffer_set: req.gbuffer_set,
            ibl_set: req.ibl_set,
            scgi_set: history_set,
        }
    });
    let emissive_build = if world_side && settings.estimation && req.instance_count > 0 {
        match (req.ray_set, pipelines.emissive_build()) {
            (Some(ray_set), Some(pass)) => {
                tables.note_emissive_build(emissive_changed.len() as u32);
                Some(GiEmissiveBuildDraw {
                    pass,
                    push: pack_emissive_build_push(OBJECT_TABLE_CAPACITY, emissive_changed),
                    groups: if emissive_changed.is_empty() {
                        emissive_build_groups(OBJECT_TABLE_CAPACITY)
                    } else {
                        emissive_build_groups_for(emissive_changed.len())
                    },
                    gi_set,
                    instance_set: req.instance_set,
                    ray_set,
                    texture_set: req.texture_set,
                })
            }
            _ => None,
        }
    } else {
        None
    };
    let light_sampling =
        if world_side && settings.estimation && req.instance_count > 0 && light_sample_count > 0 {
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
    let bounce_alloc =
        if world_side && settings.estimation && settings.multi_bounce && settings.bounce_alloc {
            pipelines.bounce_alloc().map(|pass| GiBounceAllocDraw {
                pass,
                groups: bounce_alloc_groups(GI_BOUNCE_REQUEST_CAPACITY),
                gi_set,
            })
        } else {
            None
        };
    let estimation = if world_side && settings.estimation && req.instance_count > 0 {
        match (req.ray_set, pipelines.estimation()) {
            (Some(ray_set), Some(pass)) => Some(GiEstimationDraw {
                pass,
                groups: estimation_groups(config.capacity),
                frame_set: req.frame_set,
                gi_set,
                instance_set: req.instance_set,
                ray_set,
                shadow_set: req.shadow_set,
                texture_set: req.texture_set,
            }),
            _ => None,
        }
    } else {
        None
    };
    let screen_chain = settings.scgi && (screen_only || estimation.is_some());
    let spatial_filter = (world_side && screen_chain).then(|| GiSpatialFilterDraw {
        pass: pipelines.spatial_filter(),
        push: pack_spatial_filter_push(
            settings.spatial_filter,
            SPATIAL_FILTER_TAPS,
            frame_index,
            config.capacity,
            settings.spatial_radius,
        ),
        groups: spatial_filter_groups(config.capacity),
        frame_set: req.frame_set,
        gi_set,
    });
    let temporal_filter = spatial_filter.as_ref().map(|_| GiTemporalFilterDraw {
        pass: pipelines.temporal_filter(),
        push: pack_temporal_filter_push(
            settings.temporal_filter && history_contiguous,
            config.capacity,
            frame_index,
            settings.temporal_smoothing,
        ),
        groups: spatial_filter_groups(config.capacity),
        frame_set: req.frame_set,
        gi_set,
    });
    let screen_gather = if screen_only || temporal_filter.is_some() {
        let low = scgi.low_extent();
        if low.width == 0 || low.height == 0 {
            None
        } else {
            Some(GiScreenGatherDraw {
                pass: pipelines.screen_gather(),
                push: pack_screen_gather_push(
                    low,
                    extent,
                    frame_index,
                    settings.normal_source,
                    settings.lookup_samples,
                ),
                groups: alloc_grid(extent).1,
                frame_set: req.frame_set,
                gi_set,
                gbuffer_set: req.gbuffer_set,
                target_set: scgi.set(slot),
            })
        }
    } else {
        None
    };
    let denoise = screen_gather.as_ref().map_or_else(Vec::new, |_| {
        let low = scgi.low_extent();
        (0..settings.denoise_passes)
            .map(|k| GiDenoiseDraw {
                pass: pipelines.denoise(),
                push: pack_denoise_push(low, extent, DENOISE_STEPS[k as usize % DENOISE_STEPS.len()]),
                groups: alloc_grid(extent).1,
                frame_set: req.frame_set,
                gbuffer_set: req.gbuffer_set,
                target_set: if k % 2 == 0 { scgi.set(slot) } else { scgi.set_reverse(slot) },
            })
            .collect()
    });
    let upsample = screen_gather.as_ref().map(|_| {
        let low = scgi.low_extent();
        let target_set = if settings.denoise_passes % 2 == 1 {
            scgi.set_reverse(slot)
        } else {
            scgi.set(slot)
        };
        GiUpsampleDraw {
            pass: pipelines.upsample(),
            push: pack_upsample_push(low, extent, u32::from(settings.upsample_bilinear)),
            groups: upsample_groups(extent),
            frame_set: req.frame_set,
            gbuffer_set: req.gbuffer_set,
            target_set,
        }
    });
    let scgi_set = scgi.sample_set(slot, false);
    let cover = settings.cover_enabled().then(|| pipelines.cover());
    let marker = settings.markers_enabled().then(|| pipelines.marker());
    let wire = settings.voxel_wire_enabled().then(|| pipelines.wire());
    let wire_edges = config.cascades * config.res * config.res * config.res * 3;
    let wire_options = u32::from(settings.voxel_wire_finest_only) << 1;
    let view_draw = (cover.is_some() || marker.is_some() || wire.is_some()).then(|| GiViewDraw {
        cover,
        marker,
        wire,
        wire_push: pack_voxel_wire_push(
            settings.view,
            wire_options,
            extent,
            settings.voxel_wire_shrink,
        ),
        wire_edges,
        push: pack_view_push(settings.view, settings.normal_source, extent),
        frame_set: req.frame_set,
        gbuffer_set: req.gbuffer_set,
        gi_set,
        scgi_set,
        capacity: config.capacity,
        ldr_view: req.ldr.0,
        ldr_image: req.ldr.1,
        extent: req.ldr.2,
    });
    let has_upsample = upsample.is_some();
    let draw = GiFrameDraw {
        world_side,
        scrolling: offsets_changed.then(|| pipelines.scrolling()),
        scrolling_groups: scrolling_groups(config.cascades, config.res),
        eviction: pipelines.eviction(),
        eviction_groups: eviction_groups(config.capacity),
        defrag: pipelines.defrag(),
        defrag_waves: waves,
        alloc,
        emissive_build,
        light_sampling,
        estimation,
        bounce_alloc,
        spatial_filter,
        temporal_filter,
        screen_gather,
        denoise,
        upsample,
        gi_set,
        view: view_draw,
        ring_buf,
        counters_buf,
        stats_readback_buf,
        keep_emissive_counter: !world_side || !emissive_changed.is_empty(),
        keep_stats_counters: !world_side,
    };
    Ok(GiPreparedFrame {
        prepared: Prepared::recorded(draw),
        scgi_set,
        scgi_consumer: scgi_consumer_enabled(settings.scgi, has_upsample, false),
    })
}

/// 关闭 GI 或无相机时重置门控与历史状态，避免重开首帧误沿用过时辐照度直接进入冻结。
fn reset_inactive_state(
    state: &mut GiFrameState,
    scgi: &mut ScgiTargets,
    tables: &mut SurfaceCacheTable,
) {
    state.was_enabled = false;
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
}
