//! 帧秒表：CPU 分段 Instant 计时（场景备料细分 + 特性与功能备料 + 录制提交 + 呈现）+
//! GPU 单次查池取回 + 帧样本入账。现场用法：帧起 `start`，各段结束点收口，帧末 `push` 入账。

use std::time::Instant;

use bevy::ecs::error::BevyError;

use crate::common::error_syntax::ResultTierExt;
use crate::render::{FrameSample, GpuFrameTimings, GpuTimer, PerfLedger};

/// 帧秒表（`draw_frame` 的局部）：CPU 分段计时 + GPU 全帧单次取回读数，帧末一次入账。
///
/// 段落严格按帧内执行顺序起止；让路帧（最小化 / acquire 过时）走不到 [`Self::push`]，不入账。
pub(in crate::driver) struct FrameStopwatch {
    frame_wall_ms: f32,
    seg: Instant,
    wait_slot_ms: f32,
    acquire_ms: f32,
    assemble_ms: f32,
    rings_ms: f32,
    rings_scene_prep_ms: f32,
    rings_dirty_log_ms: f32,
    rings_view_light_ms: f32,
    rings_ibl_ms: f32,
    rings_aabb_ms: f32,
    rings_shadow_ubo_ms: f32,
    rings_cluster_ms: f32,
    rings_prepare_gi_ms: f32,
    rings_tables_ms: f32,
    record_submit_ms: f32,
    present_ms: f32,
    /// 本槽两帧前提交的完整 GPU 分段读数（单次 `fetch_frame` 产出；停用时全 0）。
    gpu: GpuFrameTimings,
}

impl FrameStopwatch {
    /// 帧起：记墙钟时刻，开启第一段（帧槽等待）。
    pub(in crate::driver) fn start(perf: &mut PerfLedger) -> Self {
        Self {
            frame_wall_ms: perf.mark_frame_start(),
            seg: Instant::now(),
            wait_slot_ms: 0.0,
            acquire_ms: 0.0,
            assemble_ms: 0.0,
            rings_ms: 0.0,
            rings_scene_prep_ms: 0.0,
            rings_dirty_log_ms: 0.0,
            rings_view_light_ms: 0.0,
            rings_ibl_ms: 0.0,
            rings_aabb_ms: 0.0,
            rings_shadow_ubo_ms: 0.0,
            rings_cluster_ms: 0.0,
            rings_prepare_gi_ms: 0.0,
            rings_tables_ms: 0.0,
            record_submit_ms: 0.0,
            present_ms: 0.0,
            gpu: GpuFrameTimings::default(),
        }
    }

    /// 帧槽等待段收口 + GPU 帧计时**单次查池**取回（本槽 fence 已等完，timestamp 可读）。
    pub(in crate::driver) fn wait_slot_done(
        &mut self,
        timer: &mut GpuTimer,
        slot: usize,
    ) -> Result<(), BevyError> {
        self.wait_slot_ms = self.lap();
        self.gpu = timer
            .fetch_frame(slot)
            .or_fatal("GPU 帧计时取回失败，渲染链无法继续")?
            .unwrap_or_default();
        Ok(())
    }

    /// acquire 段收口。
    pub(in crate::driver) fn acquire_done(&mut self) {
        self.acquire_ms = self.lap();
    }

    /// DrawList 组装段收口。
    pub(in crate::driver) fn assemble_done(&mut self) {
        self.assemble_ms = self.lap();
    }

    /// 场景准备子段 1（组装核验 + 脏集取走 + 装配日志）收口。
    pub(in crate::driver) fn rings_dirty_log_done(&mut self) {
        self.rings_dirty_log_ms = self.lap();
    }

    /// 场景准备子段 2（相机视图 + 方向光/环境光收集）收口。
    pub(in crate::driver) fn rings_view_light_done(&mut self) {
        self.rings_view_light_ms = self.lap();
    }

    /// 场景准备子段 3 兼容占位（IBL 备料由独立特性托管统一计入特性备料段，本子段保留恒 ~0）。
    pub(in crate::driver) fn rings_ibl_done(&mut self) {
        self.rings_ibl_ms = self.lap();
    }

    /// 场景准备子段 4（场景世界 AABB 缓存）收口。
    pub(in crate::driver) fn rings_aabb_done(&mut self) {
        self.rings_aabb_ms = self.lap();
    }

    /// 场景准备子段 5 兼容占位（阴影备料由独立特性托管统一计入特性备料段），并汇总 `rings_scene_prep_ms`。
    pub(in crate::driver) fn rings_shadow_ubo_done(&mut self) {
        self.rings_shadow_ubo_ms = self.lap();
        self.rings_scene_prep_ms = self.rings_dirty_log_ms
            + self.rings_view_light_ms
            + self.rings_ibl_ms
            + self.rings_aabb_ms
            + self.rings_shadow_ubo_ms;
    }

    /// `rings` 第二段（ECS 灯光同步与 cluster UBO 写入）收口。
    pub(in crate::driver) fn rings_cluster_done(&mut self) {
        self.rings_cluster_ms = self.lap();
    }

    /// `rings` 第三段（model/material/presence/lod 四实例环写入）收口。
    pub(in crate::driver) fn rings_tables_done(&mut self) {
        self.rings_tables_ms = self.lap();
    }

    /// `rings` 收口（光追/托管特性/主帧 UBO/可见性/调试叠层/后处理/扩展全套 CPU 备料）并汇总 `rings_ms`。
    pub(in crate::driver) fn rings_prepare_gi_done(&mut self) {
        self.rings_prepare_gi_ms = self.lap();
        self.rings_ms = self.rings_scene_prep_ms
            + self.rings_cluster_ms
            + self.rings_prepare_gi_ms
            + self.rings_tables_ms;
    }

    /// 录制/提交段收口。
    pub(in crate::driver) fn record_done(&mut self) {
        self.record_submit_ms = self.lap();
    }

    /// present 段收口。
    pub(in crate::driver) fn present_done(&mut self) {
        self.present_ms = self.lap();
    }

    /// 帧样本入账（只进计量，不驱动绘制）。
    pub(in crate::driver) fn push(
        self,
        perf: &mut PerfLedger,
        instance_rows: u32,
        visible_rows: u32,
    ) {
        let cpu_total_ms = self.wait_slot_ms
            + self.acquire_ms
            + self.assemble_ms
            + self.rings_ms
            + self.record_submit_ms
            + self.present_ms;
        let g = self.gpu;
        perf.push(FrameSample {
            frame_wall_ms: self.frame_wall_ms,
            wait_slot_ms: self.wait_slot_ms,
            acquire_ms: self.acquire_ms,
            assemble_ms: self.assemble_ms,
            rings_ms: self.rings_ms,
            rings_scene_prep_ms: self.rings_scene_prep_ms,
            rings_dirty_log_ms: self.rings_dirty_log_ms,
            rings_view_light_ms: self.rings_view_light_ms,
            rings_ibl_ms: self.rings_ibl_ms,
            rings_aabb_ms: self.rings_aabb_ms,
            rings_shadow_ubo_ms: self.rings_shadow_ubo_ms,
            rings_shadow_ms: self.rings_scene_prep_ms,
            rings_cluster_ms: self.rings_cluster_ms,
            rings_prepare_gi_ms: self.rings_prepare_gi_ms,
            rings_tables_ms: self.rings_tables_ms,
            record_submit_ms: self.record_submit_ms,
            present_ms: self.present_ms,
            cpu_total_ms,
            gpu_compute_ms: g.compute_ms,
            gpu_shadow_ms: g.shadow.depth_total_ms,
            gpu_shadow_build_ms: g.shadow.build_ms,
            gpu_shadow_c0_ms: g.shadow.c0_ms,
            gpu_shadow_c1_ms: g.shadow.c1_ms,
            gpu_shadow_c2_ms: g.shadow.c2_ms,
            gpu_shadow_c3_ms: g.shadow.c3_ms,
            gpu_shadow_eval_ms: g.shadow.eval_ms,
            gpu_gbuffer_ms: g.gbuffer_ms,
            gpu_composite_ms: g.composite_ms,
            gpu_transparent_ms: g.transparent_ms,
            gpu_lighting_ms: g.lighting_ms,
            gpu_hiz_ms: g.hiz_ms,
            gpu_present_ms: g.present_ms,
            gpu_ibl_capture_ms: g.ibl_capture_ms,
            gpu_ray_tracing_tlas_ms: g.rt_tlas_ms,
            gpu_ray_tracing_rays_ms: g.rt_rays_ms,
            gpu_gi_ms: g.gi.total_ms,
            gpu_gi_world_prep_ms: g.gi.world_prep_ms,
            gpu_gi_estimate_ms: g.gi.estimate_ms,
            gpu_gi_world_filter_ms: g.gi.world_filter_ms,
            gpu_gi_screen_ms: g.gi.screen_ms,
            gpu_gi_tlas_ms: g.gi.tlas_ms,
            gpu_ssao_ms: g.ssao_ms,
            gpu_ssr_ms: g.ssr_ms,
            gpu_total_ms: g.total_ms,
            instance_rows,
            visible_rows,
        });
    }

    /// 收当前段：取相对段起点的毫秒数并重标段起点。
    fn lap(&mut self) -> f32 {
        let ms = ms_since(self.seg);
        self.seg = Instant::now();
        ms
    }
}

/// 自 `start` 起的毫秒数（帧样本 CPU 分段）。
fn ms_since(start: Instant) -> f32 {
    start.elapsed().as_secs_f32() * 1000.0
}
