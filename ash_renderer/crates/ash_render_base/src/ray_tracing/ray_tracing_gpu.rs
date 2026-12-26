//! 光线求交运行时自治包：收拢 `RayTracingPipelines` + 懒分配 `RayDebugTargets` +
//! 分辨率无关 `RaySceneSet` + `RayScene` 与跨帧 TLAS 构建状态机（[`RayTracingFrameState`]），
//! 用字段声明序锁定拆除顺序（pipelines → debug_targets → scene_set → ray）。

use ash::vk;
use bevy::math::Vec3;
use bevy::prelude::Resource;

use ash_common::bytes::{put_f32s, read_f32_le, read_u32_le};
use ash_render_core::error::Result;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::barrier::MemoryBarrierDesc;
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::one_shot_readback::OneShotCmd;
use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::core::pipeline::render_pack_lifecycle::{
    RenderPackLifecycle, RenderPackTier, ResizeContext,
};
use ash_render_core::resident::assets::mesh_pool::MeshPool;
use ash_render_core::resident::tables::instance_table::InstanceTable;
use ash_render_core::stats::prepared::SegmentOutcome;

use super::config::RayTracingSettings;
use super::passes::{ray_debug_draw, tlas_build_draw, RayTracingFrameDraw};
use super::port::{GpuRayPickHit, GpuRayPickOutcome};
use super::resources::{
    RayDebugTargets, RayPickTarget, RayScene, RaySceneSet, RayTracingPipelines, TlasBuildMode,
    RAY_PICK_PUSH_SIZE, RAY_PICK_RESULT_SIZE,
};

/// 单射线拾取查询参数。
#[derive(Clone, Copy, Debug)]
pub struct RayPickQuery {
    pub origin: Vec3,
    pub dir: Vec3,
    pub tmin: f32,
    pub tmax: f32,
}

/// 场景脏状态输入（用于跳过静态帧 TLAS 重建或走动态 `UPDATE`）。
#[derive(Clone, Copy, Debug, Default)]
pub struct TlasDirtyHint {
    pub scene_clean: bool,
    pub model_only: bool,
    pub lod_pending: bool,
    pub mask_alpha_test: bool,
}

/// `RayTracingGpu::prepare` 的帧级只读入参束。
pub struct RayTracingPrepareInput<'a> {
    pub ctx: &'a Context,
    pub settings: RayTracingSettings,
    pub pool: &'a MeshPool,
    pub instance_table: &'a InstanceTable,
    pub dirty_hint: TlasDirtyHint,
    pub dirty_models_empty: bool,
    pub slot: usize,
    pub instance_count: u32,
    pub extent: vk::Extent2D,
}

/// `RayTracingGpu::prepare` 的帧级备料返回：② 段录制束、本帧就绪的场景求交集
///（供 GI 与 RT 阴影在同帧直接消费，杜绝首帧/resize 滞后）以及两段自报追踪结果。
pub struct RayTracingPrepared<'a> {
    pub draw: Option<RayTracingFrameDraw<'a>>,
    pub ready_set: Option<DescSet>,
    pub tlas_outcome: SegmentOutcome,
    pub debug_outcome: SegmentOutcome,
}

/// 跨帧 TLAS 构建状态机（每帧槽独立跟踪已构建版本，静态场景零重复构建）。
struct RayTracingFrameState {
    /// 每帧槽已同步至 BLAS 地址表的 `(blas_generation, lod_generation)`；
    /// 逐槽独立追踪，仅更新当前被 fence 确认空闲的槽位，消除跨帧写读竞态。
    slot_blas_addr_version: [(u64, u64); MAX_FRAMES_IN_FLIGHT],
    /// 场景或变换发生变化时递增的全局代际；`full_epoch` 记录必须全量 `BUILD` 的代际。
    scene_epoch: u64,
    full_epoch: u64,
    slot_built: [bool; MAX_FRAMES_IN_FLIGHT],
    slot_scene_epoch: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_full_epoch: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_blas_generation: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_tlas_generation: [u64; MAX_FRAMES_IN_FLIGHT],
    slot_instance_count: [u32; MAX_FRAMES_IN_FLIGHT],
    slot_mask_alpha_test: [bool; MAX_FRAMES_IN_FLIGHT],
}

impl Default for RayTracingFrameState {
    fn default() -> Self {
        Self {
            slot_blas_addr_version: [(u64::MAX, u64::MAX); MAX_FRAMES_IN_FLIGHT],
            scene_epoch: 1,
            full_epoch: 1,
            slot_built: [false; MAX_FRAMES_IN_FLIGHT],
            slot_scene_epoch: [0; MAX_FRAMES_IN_FLIGHT],
            slot_full_epoch: [0; MAX_FRAMES_IN_FLIGHT],
            slot_blas_generation: [u64::MAX; MAX_FRAMES_IN_FLIGHT],
            slot_tlas_generation: [u64::MAX; MAX_FRAMES_IN_FLIGHT],
            slot_instance_count: [0; MAX_FRAMES_IN_FLIGHT],
            slot_mask_alpha_test: [false; MAX_FRAMES_IN_FLIGHT],
        }
    }
}

/// `RayTracingFrameState::decide_tlas_mode` 的输入快照。
#[derive(Clone, Copy)]
struct TlasDecisionInput {
    slot: usize,
    instance_count: u32,
    blas_pending: usize,
    blas_generation: u64,
    tlas_generation: u64,
    dirty_hint: TlasDirtyHint,
    dirty_models_empty: bool,
}

impl RayTracingFrameState {
    /// 指定帧槽的 BLAS 地址表是否相对 `(blas_generation, lod_generation)` 过期。
    #[must_use]
    fn blas_addresses_stale(&self, slot: usize, blas_generation: u64, lod_generation: u64) -> bool {
        self.slot_blas_addr_version[slot] != (blas_generation, lod_generation)
    }

    /// 标记指定帧槽的 BLAS 地址表已同步至 `(blas_generation, lod_generation)`。
    fn mark_blas_addresses_synced(&mut self, slot: usize, blas_generation: u64, lod_generation: u64) {
        self.slot_blas_addr_version[slot] = (blas_generation, lod_generation);
    }

    /// 推进场景代际并裁决本槽 TLAS 构建模式（`None` = 静态复用 / 空场，`Build` / `Update`）。
    fn decide_tlas_mode(&mut self, query: TlasDecisionInput) -> Option<TlasBuildMode> {
        let changed = !query.dirty_hint.scene_clean || !query.dirty_models_empty;
        if changed {
            self.scene_epoch = self.scene_epoch.wrapping_add(1);
            if !query.dirty_hint.model_only || query.dirty_hint.lod_pending {
                self.full_epoch = self.scene_epoch;
            }
        }
        if query.instance_count == 0 {
            return None;
        }
        let slot = query.slot;
        let need_full_build = !self.slot_built[slot]
            || query.blas_pending > 0
            || query.blas_generation != self.slot_blas_generation[slot]
            || query.tlas_generation != self.slot_tlas_generation[slot]
            || query.instance_count != self.slot_instance_count[slot]
            || query.dirty_hint.mask_alpha_test != self.slot_mask_alpha_test[slot]
            || self.slot_full_epoch[slot] != self.full_epoch;
        if need_full_build {
            self.slot_built[slot] = true;
            self.slot_scene_epoch[slot] = self.scene_epoch;
            self.slot_full_epoch[slot] = self.full_epoch;
            self.slot_blas_generation[slot] = query.blas_generation;
            self.slot_tlas_generation[slot] = query.tlas_generation;
            self.slot_instance_count[slot] = query.instance_count;
            self.slot_mask_alpha_test[slot] = query.dirty_hint.mask_alpha_test;
            return Some(TlasBuildMode::Build);
        }
        if self.slot_scene_epoch[slot] != self.scene_epoch {
            self.slot_scene_epoch[slot] = self.scene_epoch;
            return Some(TlasBuildMode::Update);
        }
        None
    }
}

/// 调试视图段的追踪结果裁决（空场或未分配时不得误报 `Recorded`）。
fn debug_segment_outcome(debug_enabled: bool, debug_recorded: bool) -> SegmentOutcome {
    if !debug_enabled {
        SegmentOutcome::Disabled("RayTracingSettings.debug=false")
    } else if debug_recorded {
        SegmentOutcome::Recorded
    } else {
        SegmentOutcome::AutoSkipped("空场")
    }
}

/// 光线求交初始化阶段 A 产物（设备支持时才存在）。
pub struct RayTracingStage {
    ray: RayScene,
    scene_set: RaySceneSet,
    debug_targets: RayDebugTargets,
    pick_target: RayPickTarget,
}

impl RayTracingStage {
    /// 阶段 A：设备支持求交时建 `RayScene` + 常驻 `RaySceneSet` + 仅含布局的懒分配 `RayDebugTargets`/`RayPickTarget`；
    /// 不支持返回 `Ok(None)`。默认启动零调试/拾取显存分配。
    ///
    /// # Errors
    /// 加速结构、场景集或调试/拾取布局创建失败。
    pub fn try_new(ctx: &Context, extent: vk::Extent2D) -> Result<Option<Self>> {
        let Some(ray) = RayScene::new(ctx)? else {
            return Ok(None);
        };
        let scene_set = RaySceneSet::new(ctx)?;
        let debug_targets = RayDebugTargets::new(ctx, extent)?;
        let pick_target = RayPickTarget::new(ctx)?;
        Ok(Some(Self {
            ray,
            scene_set,
            debug_targets,
            pick_target,
        }))
    }

    /// 交出三套描述符集布局（`RAY_SCENE_SET_DESC` + `RAY_DEBUG_SET_DESC` + `RAY_PICK_SET_DESC`）供 `SetLayouts` 登记。
    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 3] {
        [
            self.scene_set.set_layout(),
            self.debug_targets.set_layout(),
            self.pick_target.set_layout(),
        ]
    }

    /// 阶段 B：接入 `SetLayouts` 建三条 compute 管线，产出单资源 [`RayTracingGpu`]。
    ///
    /// # Errors
    /// 管线创建失败。
    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<RayTracingGpu> {
        let pipelines = RayTracingPipelines::new(ctx, set_layouts, shaders)?;
        Ok(RayTracingGpu {
            pipelines,
            debug_targets: self.debug_targets,
            pick_target: self.pick_target,
            scene_set: self.scene_set,
            ray: self.ray,
            state: RayTracingFrameState::default(),
            last_instances: 0,
            last_tlas_slot: None,
        })
    }
}

/// 光线求交自治 GPU 运行时资源（仅在设备支持求交时插入 World）。
///
/// 字段声明顺序即 `Drop` 顺序：先拆 `pipelines`，再拆 `debug_targets`、`pick_target`、`scene_set`，
/// 最后拆 `ray`（BLAS/TLAS）。
#[derive(Resource)]
pub struct RayTracingGpu {
    pipelines: RayTracingPipelines,
    debug_targets: RayDebugTargets,
    pick_target: RayPickTarget,
    scene_set: RaySceneSet,
    ray: RayScene,
    state: RayTracingFrameState,
    /// 上一帧的 TLAS 实例数（供 `ray_tracing_stats` / `ray_tracing_census` 只读查询）。
    last_instances: u32,
    /// 最近一次已成功提交且 TLAS 非空的帧槽（供单射线精确拾取安全复用）。
    last_tlas_slot: Option<usize>,
}

impl RenderPackLifecycle for RayTracingGpu {
    fn pack_name(&self) -> &'static str {
        "RayTracingGpu"
    }

    fn tier(&self) -> RenderPackTier {
        RenderPackTier::Base
    }

    fn resize_idle(&mut self, rc: &ResizeContext<'_>) -> Result<()> {
        self.debug_targets.resize_idle(rc.ctx, rc.extent)
    }

    fn reload_pipelines_idle(&mut self, r: &mut PipelineReloader<'_>) -> Result<()> {
        let (ctx, layouts, shaders, dirty) = (r.ctx(), r.layouts(), r.shaders(), r.dirty());
        self.pipelines
            .reload_if_affected(ctx, layouts, shaders, dirty, r.rebuilt_mut())
    }
}

impl RayTracingGpu {

    /// 窗口 resize 时按需重建调试图（默认 `debug=false` 零开销）；`scene_set` 与分辨率无关。
    pub fn resize_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.debug_targets.resize_idle(ctx, extent)
    }

    /// 窗口 resize 兼容入口（内部转 `resize_idle`）。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.debug_targets.resize(ctx, extent)
    }

    /// 供 GI `estimation`/`light_sampling`/`emissive_build` 与 RT 阴影取当前槽场景求交集
    ///（`RAY_SCENE_SET_DESC`；未绑定时返回 `None`，resize 期间持续保持 `Some`）。
    #[must_use]
    pub fn ready_set(&self, slot: usize) -> Option<DescSet> {
        self.scene_set
            .bindings_ready()
            .then(|| self.scene_set.set(slot))
    }

    /// 供上传链维护 BLAS 注册表。
    pub fn ray_mut(&mut self) -> &mut RayScene {
        &mut self.ray
    }

    /// 只读借出 [`RayScene`]（供驱动层同步 BLAS 地址表）。
    #[must_use]
    pub fn ray_scene(&self) -> &RayScene {
        &self.ray
    }

    /// 本帧槽的 BLAS 地址表是否相对当前 BLAS/LOD 代际过期（逐槽独立追踪，防跨帧写读竞态）。
    #[must_use]
    pub fn blas_addresses_stale(&self, slot: usize, lod_generation: u64) -> bool {
        self.state
            .blas_addresses_stale(slot, self.ray.blas_generation(), lod_generation)
    }

    /// 标记本帧槽的 BLAS 地址表已完成同步至当前 BLAS/LOD 代际。
    pub fn mark_blas_addresses_synced(&mut self, slot: usize, lod_generation: u64) {
        let blas_gen = self.ray.blas_generation();
        self.state
            .mark_blas_addresses_synced(slot, blas_gen, lod_generation);
    }

    /// 帧备料：同步懒分配调试目标 → TLAS 容量保证 → 场景描述符集绑定 → TLAS 构建判定 →
    /// 产出 ② 段录制束与两段自报追踪结果。
    ///
    /// # Errors
    /// 调试目标分配/释放、TLAS 扩容、描述符集写入或统计清零失败。
    pub fn prepare<'a>(
        &'a mut self,
        input: RayTracingPrepareInput<'_>,
        wait: &mut dyn FnMut() -> Result<()>,
    ) -> Result<RayTracingPrepared<'a>> {
        if !input.settings.enabled {
            self.last_instances = 0;
            self.last_tlas_slot = None;
            self.debug_targets
                .sync_active(input.ctx, false, input.extent, wait)?;
            return Ok(RayTracingPrepared {
                draw: None,
                ready_set: None,
                tlas_outcome: SegmentOutcome::Disabled("RayTracingSettings.enabled=false"),
                debug_outcome: SegmentOutcome::Disabled("光线求交关"),
            });
        }

        // 先按开关同步调试目标（关闭态立即归还显存；开启态按需懒分配）。
        self.debug_targets
            .sync_active(input.ctx, input.settings.debug, input.extent, wait)?;

        self.ray
            .ensure_tlas_capacity(input.ctx, input.instance_count, wait)?;
        let handles: [vk::AccelerationStructureKHR; MAX_FRAMES_IN_FLIGHT] =
            std::array::from_fn(|i| self.ray.tlas_handle(i));
        let ready = self.scene_set.ensure_bindings(handles, input.pool)?;
        let debug_skip = debug_segment_outcome(input.settings.debug, false);
        if !ready {
            self.last_instances = 0;
            self.last_tlas_slot = None;
            return Ok(RayTracingPrepared {
                draw: None,
                ready_set: None,
                tlas_outcome: SegmentOutcome::AutoSkipped("空场"),
                debug_outcome: debug_skip,
            });
        }
        let ready_set = Some(self.scene_set.set(input.slot));

        if self.debug_targets.is_allocated() {
            self.debug_targets.clear_stats(input.slot)?;
        }
        self.last_instances = input.instance_count;
        if input.instance_count == 0 {
            self.last_tlas_slot = None;
        }

        let Some(instance_buffer) = input.instance_table.tlas_instance_buffer(input.slot) else {
            return Ok(RayTracingPrepared {
                draw: None,
                ready_set,
                tlas_outcome: SegmentOutcome::AutoSkipped("空场"),
                debug_outcome: debug_skip,
            });
        };
        // Safety：本实例仅在 ray_tracing_support 启用 BDA 时构建，instance_buffer 携带 BDA 用途且存活。
        let instance_address = unsafe { input.ctx.buffer_address(instance_buffer) };
        let (Some(vertex_base), Some(index_base)) =
            (input.pool.vertex_address(), input.pool.index_address())
        else {
            return Ok(RayTracingPrepared {
                draw: None,
                ready_set,
                tlas_outcome: SegmentOutcome::AutoSkipped("空场"),
                debug_outcome: debug_skip,
            });
        };

        let blas_generation = self.ray.blas_generation();
        let blas_pending = self.ray.blas_pending_count();
        let tlas_generation = self.ray.tlas_generation();
        let mode = self.state.decide_tlas_mode(TlasDecisionInput {
            slot: input.slot,
            instance_count: input.instance_count,
            blas_pending,
            blas_generation,
            tlas_generation,
            dirty_hint: input.dirty_hint,
            dirty_models_empty: input.dirty_models_empty,
        });
        let tlas_build = mode.and_then(|build_mode| {
            tlas_build_draw(
                self.pipelines.tlas_build(),
                input.instance_count,
                instance_address,
                input.dirty_hint.mask_alpha_test,
                build_mode,
            )
        });
        let tlas_outcome = if tlas_build.is_some() || blas_pending > 0 {
            SegmentOutcome::Recorded
        } else if input.instance_count == 0 {
            SegmentOutcome::AutoSkipped("空场")
        } else {
            SegmentOutcome::AutoSkipped("静态场景 TLAS 复用")
        };

        let debug = if input.instance_count > 0
            && input.settings.debug
            && let (Some(debug_set), Some(debug_img)) = (
                self.debug_targets.set(input.slot),
                self.debug_targets.debug_image(input.slot),
            ) {
            Some(ray_debug_draw(
                self.pipelines.ray_debug(),
                self.scene_set.set(input.slot),
                debug_set,
                debug_img.image(),
                input.extent,
                input.settings.view,
            ))
        } else {
            None
        };
        let debug_outcome = debug_segment_outcome(input.settings.debug, debug.is_some());

        Ok(RayTracingPrepared {
            draw: Some(RayTracingFrameDraw::new(
                &mut self.ray,
                (vertex_base, index_base),
                tlas_build,
                debug,
            )),
            ready_set,
            tlas_outcome,
            debug_outcome,
        })
    }

    /// `queue_submit` 成功后发布本槽已提交状态（供调试统计/dump 与单射线拾取安全复用）。
    pub fn on_submitted(&mut self, slot: usize, debug_recorded: bool) {
        if debug_recorded {
            self.debug_targets.mark_submitted(slot);
        }
        if self.last_instances > 0
            && self.scene_set.bindings_ready()
            && self.state.slot_built[slot]
        {
            self.last_tlas_slot = Some(slot);
        }
    }

    /// 返回当前可用于单射线精确拾取的最近已提交 TLAS 帧槽；未就绪或空场时为 `None`。
    #[must_use]
    pub(crate) fn pickable_tlas_slot(&self) -> Option<usize> {
        if self.last_instances == 0 || !self.scene_set.bindings_ready() {
            return None;
        }
        self.last_tlas_slot
            .filter(|&slot| self.state.slot_built[slot])
    }

    /// 在调用方已排空在飞帧的前提下，派发 1 条 compute 线程执行硬件 TLAS 单射线拾取并读回 32B 结果。
    ///
    /// # Errors
    /// 拾取目标懒分配、命令录制提交或结果回读失败。
    pub(crate) fn pick_ray_idle(
        &mut self,
        ctx: &Context,
        tlas_slot: usize,
        instance_set: DescSet,
        bindless_set: DescSet,
        query: RayPickQuery,
    ) -> Result<GpuRayPickOutcome> {
        if self.last_instances == 0
            || !self.scene_set.bindings_ready()
            || !self.state.slot_built[tlas_slot]
        {
            return Ok(GpuRayPickOutcome::Unavailable);
        }
        let (pick_set, result_buf) = self.pick_target.ensure_allocated(ctx)?;
        let scene_set = self.scene_set.set(tlas_slot);
        let mut push = [0u8; RAY_PICK_PUSH_SIZE as usize];
        put_f32s(
            &mut push,
            0,
            &[
                query.origin.x,
                query.origin.y,
                query.origin.z,
                query.tmin,
                query.dir.x,
                query.dir.y,
                query.dir.z,
                query.tmax,
            ],
        );
        // # Safety: 调用方已排空在飞帧，本槽 TLAS、对象表与 bindless 贴图表均只读存活至 submit_and_wait 返回。
        unsafe {
            let cmd = OneShotCmd::begin(ctx)?;
            self.pipelines.ray_pick().record_no_barrier(
                &ctx.device,
                cmd.cb,
                &[instance_set, bindless_set, scene_set, pick_set],
                &push,
                1,
            );
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                src_access: vk::AccessFlags::SHADER_WRITE,
                dst_stage: vk::PipelineStageFlags::HOST,
                dst_access: vk::AccessFlags::HOST_READ,
            }
            .record(&ctx.device, cmd.cb);
            cmd.submit_and_wait(ctx)?;
        }
        let mut bytes = [0u8; RAY_PICK_RESULT_SIZE as usize];
        result_buf.read(0, &mut bytes)?;
        let hit_flag = read_u32_le(&bytes, 0).unwrap_or(0);
        if hit_flag == 0 {
            return Ok(GpuRayPickOutcome::Miss);
        }
        let instance_slot = read_u32_le(&bytes, 4).unwrap_or(0);
        let primitive = read_u32_le(&bytes, 8).unwrap_or(0);
        let distance = read_f32_le(&bytes, 12).unwrap_or(0.0);
        let wx = read_f32_le(&bytes, 16).unwrap_or(0.0);
        let wy = read_f32_le(&bytes, 20).unwrap_or(0.0);
        let wz = read_f32_le(&bytes, 24).unwrap_or(0.0);
        let front_face = read_u32_le(&bytes, 28).unwrap_or(0) != 0;
        Ok(GpuRayPickOutcome::Hit(GpuRayPickHit {
            instance_slot,
            primitive,
            distance,
            world_pos: Vec3::new(wx, wy, wz),
            front_face,
        }))
    }

    #[must_use]
    pub fn last_instances(&self) -> u32 {
        self.last_instances
    }

    /// 只读查询指定网格是否已有常驻 BLAS（供实体检查器与 BRP 对账，不暴露设备地址）。
    #[must_use]
    pub fn has_blas(&self, id: bevy::asset::AssetId<bevy::mesh::Mesh>) -> bool {
        self.ray.blas_address(id).is_some()
    }

    pub(super) fn ray(&self) -> &RayScene {
        &self.ray
    }

    pub(super) fn debug_targets(&self) -> &RayDebugTargets {
        &self.debug_targets
    }

    pub(super) fn debug_targets_mut(&mut self) -> &mut RayDebugTargets {
        &mut self.debug_targets
    }
}

#[cfg(test)]
mod tests {
    use super::{debug_segment_outcome, RayTracingFrameState, TlasDecisionInput, TlasDirtyHint};
    use crate::ray_tracing::resources::TlasBuildMode;
    use ash_render_core::stats::prepared::SegmentOutcome;

    fn query(
        slot: usize,
        instance_count: u32,
        blas_generation: u64,
        dirty_hint: TlasDirtyHint,
        dirty_models_empty: bool,
    ) -> TlasDecisionInput {
        TlasDecisionInput {
            slot,
            instance_count,
            blas_pending: 0,
            blas_generation,
            tlas_generation: 0,
            dirty_hint,
            dirty_models_empty,
        }
    }

    #[test]
    fn empty_scene_with_debug_enabled_reports_auto_skipped_not_recorded() {
        assert_eq!(
            debug_segment_outcome(false, false),
            SegmentOutcome::Disabled("RayTracingSettings.debug=false")
        );
        assert_eq!(
            debug_segment_outcome(true, false),
            SegmentOutcome::AutoSkipped("空场")
        );
        assert_eq!(debug_segment_outcome(true, true), SegmentOutcome::Recorded);
    }

    #[test]
    fn tlas_state_reuses_static_scene_and_refits_model_only_changes() {
        let mut state = RayTracingFrameState::default();
        let clean = TlasDirtyHint {
            scene_clean: true,
            model_only: false,
            lod_pending: false,
            mask_alpha_test: true,
        };
        // 空场不建 TLAS
        assert_eq!(state.decide_tlas_mode(query(0, 0, 0, clean, true)), None);
        // 首帧两槽均全量 Build
        assert_eq!(
            state.decide_tlas_mode(query(0, 10, 1, clean, true)),
            Some(TlasBuildMode::Build)
        );
        assert_eq!(
            state.decide_tlas_mode(query(1, 10, 1, clean, true)),
            Some(TlasBuildMode::Build)
        );
        // 静态场景后续复用跳过
        assert_eq!(state.decide_tlas_mode(query(0, 10, 1, clean, true)), None);
        // 仅变换变化走 Update（两槽各一次）
        let moved = TlasDirtyHint {
            scene_clean: false,
            model_only: true,
            lod_pending: false,
            mask_alpha_test: true,
        };
        assert_eq!(
            state.decide_tlas_mode(query(0, 10, 1, moved, false)),
            Some(TlasBuildMode::Update)
        );
        assert_eq!(
            state.decide_tlas_mode(query(1, 10, 1, clean, true)),
            Some(TlasBuildMode::Update)
        );
        // 拓扑/遮罩标志变化必须回退全量 Build
        let mask_flipped = TlasDirtyHint {
            mask_alpha_test: false,
            ..clean
        };
        assert_eq!(
            state.decide_tlas_mode(query(0, 10, 1, mask_flipped, true)),
            Some(TlasBuildMode::Build)
        );
    }

    #[test]
    fn blas_address_sync_tracks_each_flight_slot_independently() {
        let mut state = RayTracingFrameState::default();
        // 初始两槽均过期
        assert!(state.blas_addresses_stale(0, 0, 0));
        assert!(state.blas_addresses_stale(1, 0, 0));

        // 仅同步槽 0：槽 1 必须仍保持过期（绝不可被跨槽标记为已同步）
        state.mark_blas_addresses_synced(0, 0, 0);
        assert!(!state.blas_addresses_stale(0, 0, 0));
        assert!(state.blas_addresses_stale(1, 0, 0));

        // 同步槽 1 后双槽均新鲜
        state.mark_blas_addresses_synced(1, 0, 0);
        assert!(!state.blas_addresses_stale(0, 0, 0));
        assert!(!state.blas_addresses_stale(1, 0, 0));

        // BLAS 代际递增：两槽同时过期，后续逐槽各自同步
        assert!(state.blas_addresses_stale(0, 1, 0));
        assert!(state.blas_addresses_stale(1, 1, 0));
        state.mark_blas_addresses_synced(0, 1, 0);
        assert!(!state.blas_addresses_stale(0, 1, 0));
        assert!(state.blas_addresses_stale(1, 1, 0));

        // LOD 组代际递增同样触发双槽逐槽刷新
        state.mark_blas_addresses_synced(1, 1, 0);
        assert!(state.blas_addresses_stale(0, 1, 1));
        assert!(state.blas_addresses_stale(1, 1, 1));
    }
}
