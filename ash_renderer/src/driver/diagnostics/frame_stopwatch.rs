//! 帧秒表：CPU 分段 Instant 计时 + GPU 帧计时取回 + 帧样本入账。
//! 现场用法：帧起一行 start，各段结束点各一行 stop，帧末 push 入账。

use std::time::Instant;

use bevy::ecs::error::BevyError;

use crate::common::error_syntax::ResultTierExt;
use crate::render::{FrameSample, GiGpuTimings, GpuTimer, PerfLedger, ShadowGpuTimings};

/// 帧秒表（`frame_body` 的局部）：CPU 六段计时 + GPU 九段读数，帧末一次入账。
///
/// 段落严格按帧内执行顺序起止；让路帧（最小化 / acquire 过时）走不到 [`Self::push`]，
/// 不入账。
pub(in crate::driver) struct FrameStopwatch {
    /// 帧起始墙钟时刻（perf.mark_frame_start 结果）。
    frame_wall_ms: f32,
    /// 当前段起点，各段结束都相对它。
    seg: Instant,
    wait_slot_ms: f32,
    acquire_ms: f32,
    assemble_ms: f32,
    rings_ms: f32,
    rings_shadow_ms: f32,
    rings_cluster_ms: f32,
    rings_prepare_gi_ms: f32,
    rings_tables_ms: f32,
    record_submit_ms: f32,
    present_ms: f32,
    /// GPU 各段毫秒（本槽两帧前的提交，稳态下与当前帧同构；停用时恒 0）。
    gpu_sections: [f32; 11],
    /// 光线求交两段毫秒（T1→T9 TLAS、T9→T10 调试图；光线求交关/未录恒 0）。
    gpu_rt_sections: [f32; 2],
    /// 表面缓存总计与五段子计时（毫秒；GI 关/冻结恒 0）。
    gpu_gi: GiGpuTimings,
    /// 阴影六段子计时（毫秒）。
    gpu_shadow: ShadowGpuTimings,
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
            rings_shadow_ms: 0.0,
            rings_cluster_ms: 0.0,
            rings_prepare_gi_ms: 0.0,
            rings_tables_ms: 0.0,
            record_submit_ms: 0.0,
            present_ms: 0.0,
            gpu_sections: [0.0; 11],
            gpu_rt_sections: [0.0; 2],
            gpu_gi: GiGpuTimings::default(),
            gpu_shadow: ShadowGpuTimings::default(),
        }
    }

    /// 帧槽等待段收口 + GPU 帧计时取回（本槽 fence 已等完，timestamp 可读）。
    pub(in crate::driver) fn wait_slot_done(
        &mut self,
        timer: &mut GpuTimer,
        slot: usize,
    ) -> Result<(), BevyError> {
        self.wait_slot_ms = self.lap();
        self.gpu_sections = timer
            .fetch(slot)
            .or_fatal("GPU 帧计时取回失败，渲染链无法继续")?
            .unwrap_or([0.0; 11]);
        self.gpu_rt_sections = timer
            .fetch_ray_tracing(slot)
            .or_fatal("GPU 光线求交段计时取回失败，渲染链无法继续")?
            .unwrap_or([0.0; 2]);
        self.gpu_gi = timer
            .fetch_gi_breakdown(slot)
            .or_fatal("GPU 表面缓存段计时取回失败，渲染链无法继续")?
            .unwrap_or_default();
        self.gpu_shadow = timer
            .fetch_shadow_breakdown(slot)
            .or_fatal("GPU 阴影段计时取回失败，渲染链无法继续")?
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

    /// 环段第一段（装配日志/光源/IBL/AABB/shadow UBO）收口。
    pub(in crate::driver) fn rings_shadow_done(&mut self) {
        self.rings_shadow_ms = self.lap();
    }

    /// 环段第二段（post UBO/cluster）收口。
    pub(in crate::driver) fn rings_cluster_done(&mut self) {
        self.rings_cluster_ms = self.lap();
    }

    /// 环段第三段（model/material/presence/lod 四环写入）收口。
    pub(in crate::driver) fn rings_tables_done(&mut self) {
        self.rings_tables_ms = self.lap();
    }

    /// 环段收口（RT/SSAO/SSR/GI 备料与 frame UBO）并汇总四段 `rings_ms`。
    pub(in crate::driver) fn rings_prepare_gi_done(&mut self) {
        self.rings_prepare_gi_ms = self.lap();
        self.rings_ms = self.rings_shadow_ms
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
        perf.push(FrameSample {
            frame_wall_ms: self.frame_wall_ms,
            wait_slot_ms: self.wait_slot_ms,
            acquire_ms: self.acquire_ms,
            assemble_ms: self.assemble_ms,
            rings_ms: self.rings_ms,
            rings_shadow_ms: self.rings_shadow_ms,
            rings_cluster_ms: self.rings_cluster_ms,
            rings_prepare_gi_ms: self.rings_prepare_gi_ms,
            rings_tables_ms: self.rings_tables_ms,
            record_submit_ms: self.record_submit_ms,
            present_ms: self.present_ms,
            cpu_total_ms,
            gpu_compute_ms: self.gpu_sections[0],
            gpu_shadow_ms: self.gpu_sections[1],
            gpu_shadow_build_ms: self.gpu_shadow.build_ms,
            gpu_shadow_c0_ms: self.gpu_shadow.c0_ms,
            gpu_shadow_c1_ms: self.gpu_shadow.c1_ms,
            gpu_shadow_c2_ms: self.gpu_shadow.c2_ms,
            gpu_shadow_c3_ms: self.gpu_shadow.c3_ms,
            gpu_shadow_eval_ms: self.gpu_shadow.eval_ms,
            gpu_gbuffer_ms: self.gpu_sections[2],
            gpu_lighting_ms: self.gpu_sections[3],
            gpu_hiz_ms: self.gpu_sections[4],
            gpu_present_ms: self.gpu_sections[5],
            gpu_ibl_capture_ms: self.gpu_sections[8],
            gpu_ray_tracing_tlas_ms: self.gpu_rt_sections[0],
            gpu_ray_tracing_rays_ms: self.gpu_rt_sections[1],
            gpu_gi_ms: self.gpu_gi.total_ms,
            gpu_gi_world_prep_ms: self.gpu_gi.world_prep_ms,
            gpu_gi_estimate_ms: self.gpu_gi.estimate_ms,
            gpu_gi_world_filter_ms: self.gpu_gi.world_filter_ms,
            gpu_gi_screen_ms: self.gpu_gi.screen_ms,
            gpu_gi_tlas_ms: self.gpu_gi.tlas_ms,
            gpu_ssao_ms: self.gpu_sections[9],
            gpu_ssr_ms: self.gpu_sections[10],
            gpu_total_ms: self.gpu_sections[7], // [6] = 尾段，不入账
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
