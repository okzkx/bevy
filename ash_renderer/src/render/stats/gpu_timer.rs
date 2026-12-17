//! GPU timestamp 计时器：每帧槽一只 TIMESTAMP query pool（[`QUERIES_PER_FRAME`] = 24 位），
//! 帧内写 24 个 timestamp（T0–T23），下一轮该槽 fence 等完后由 [`GpuTimer::fetch_frame`]
//! **单次** `vkGetQueryPoolResults` 取回全部段落并统一维护 `NOT_READY` 回退缓存。
//!
//! 池位宽必须等于实际写入数：reset 过但没写的查询位会让 `get_query_pool_results` 报
//! `NOT_READY`，整槽读数全丢。采样阶段：T0 用 `TOP_OF_PIPE`；其余用 `BOTTOM_OF_PIPE`。
//!
//! | 位 | 采样点 | 录制序位置 | 精确分段口径 |
//! |---|---|---|---|
//! | T0 | `FrameStart` | ① 进场屏障前 | 原点（`TOP_OF_PIPE`） |
//! | T1 | `IblCapture` | ② IBL 烘焙后 | IBL 捕获（`T0→T1`） |
//! | T10 | `RayTracingTlas` | ② TLAS 构建与屏障后 | 光线求交 TLAS（`T1→T10`） |
//! | T11 | `RayTracingRays` | ② 调试图主射线后 | 光线求交射线（`T10→T11`） |
//! | T18 | `ShadowBuildStart` | ② `shadow_build` 前 | 阴影命令组装起点 |
//! | T19 | `ShadowBuildEnd` | ② `shadow_build` 后 | 阴影命令组装（`T18→T19`） |
//! | T2 | `Compute` | ② compute 前置段末 | compute 总计（`T0→T2`） |
//! | T20 | `ShadowC0` | ③ shadow 级联 0 后 | 阴影级联 0（`T2→T20`） |
//! | T21 | `ShadowC1` | ③ shadow 级联 1 后 | 阴影级联 1（`T20→T21`） |
//! | T22 | `ShadowC2` | ③ shadow 级联 2 后 | 阴影级联 2（`T21→T22`） |
//! | T3 | `Shadow` | ③ shadow 级联 3 后 | 阴影级联 3（`T22→T3`）；阴影深度总计（`T2→T3`） |
//! | T4 | `GBuffer` | ④ G-buffer 结束 | G-buffer（`T3→T4`） |
//! | T15 | `GiWorldPrep` | ④.5 GI 世界准备后 | GI 世界准备（`T4→T15`） |
//! | T16 | `GiEstimate` | ④.5 GI 辐射估计后 | GI 辐射估计（`T15→T16`） |
//! | T17 | `GiWorldFilter` | ④.5 GI 世界滤波后 | GI 世界滤波（`T16→T17`） |
//! | T5 | `SurfaceCache` | ④.5 GI 屏幕链后 | GI 屏幕链（`T17→T5`）；GI 总计（`T4→T5`） |
//! | T12 | `Ssao` | ④.6 SSAO 后 | SSAO（`T5→T12`） |
//! | T23 | `ShadowEval` | ④.65 屏幕阴影遮罩后 | 屏幕阴影求值（`T12→T23`） |
//! | T13 | `Composite` | ⑤ 合成 pass 后 | **延迟合成纯耗时（`T23→T13`）** |
//! | T14 | `Ssr` | ⑤.1 屏幕空间反射后 | SSR（`T13→T14`） |
//! | T6 | `Lighting` | ⑤.2 透明前向 + HDR 屏障后 | **透明前向纯耗时（`T14→T6`）** |
//! | T7 | `HiZ` | ⑥ Hi-Z 归约后 | Hi-Z 构建（`T6→T7`） |
//! | T8 | `PostUi` | ⑦⑧ 后处理 + UI 后 | 后处理 + UI（`T7→T8`） |
//! | T9 | `FrameEnd` | ⑨ `end_command_buffer` 前 | 尾段（`T8→T9`）；全帧总计（`T0→T9`） |

use std::sync::atomic::{AtomicBool, Ordering};

use ash::{vk, Device};
use bevy::log::warn;

use crate::common::error::Result;
use crate::render::{core::device::context::Context, core::device::context::MAX_FRAMES_IN_FLIGHT};

/// 每帧槽查询位数（= 实际写入的 T0..T23 数）。
pub(crate) const QUERIES_PER_FRAME: u32 = 24;

/// timestamp 采样点位：变体名 = 该点收尾的段，数值 = query pool 内槽位号。
#[derive(Clone, Copy, Debug)]
pub enum TimestampPoint {
    /// ① 原点：进场屏障前（`TOP_OF_PIPE`）。
    FrameStart = 0,
    /// ② IBL 烘焙结束。
    IblCapture = 1,
    /// ② compute 前置段结束。
    Compute = 2,
    /// ③ shadow depth pass 结束（含级联 3）。
    Shadow = 3,
    /// ④ G-buffer pass 结束。
    GBuffer = 4,
    /// ④.5 表面缓存 GI 结束（含屏幕链）。
    SurfaceCache = 5,
    /// ⑤.2 透明前向 + HDR 转只读结束。
    Lighting = 6,
    /// ⑥ Hi-Z 归约结束。
    HiZ = 7,
    /// ⑦⑧ 后处理 + UI 结束。
    PostUi = 8,
    /// ⑨ 全帧结束（`end_command_buffer` 前）。
    FrameEnd = 9,
    /// ② 光线求交 BLAS/TLAS 构建与屏障结束。
    RayTracingTlas = 10,
    /// ② 光线求交调试图主射线结束。
    RayTracingRays = 11,
    /// ④.6 屏幕空间环境光遮蔽（SSAO）结束。
    Ssao = 12,
    /// ⑤ 延迟光照合成 pass 结束（不含 SSR 与透明层）。
    Composite = 13,
    /// ⑤.1 屏幕空间反射（SSR）结束。
    Ssr = 14,
    /// ④.5 GI 世界侧准备结束。
    GiWorldPrep = 15,
    /// ④.5 GI 辐射估计 + bounce 申请结束。
    GiEstimate = 16,
    /// ④.5 GI 世界侧空间/时域滤波结束。
    GiWorldFilter = 17,
    /// ② shadow 命令组装开始。
    ShadowBuildStart = 18,
    /// ② shadow 命令组装结束。
    ShadowBuildEnd = 19,
    /// ③ shadow 级联 0 结束。
    ShadowC0 = 20,
    /// ③ shadow 级联 1 结束。
    ShadowC1 = 21,
    /// ③ shadow 级联 2 结束。
    ShadowC2 = 22,
    /// ④.65 独立全屏屏幕阴影遮罩（ScreenShadow）结束。
    ShadowEval = 23,
}

/// 阴影六段 GPU 计时（毫秒）：`c0..c3` 首尾相接之和等于 `depth_total_ms`（`Compute → Shadow`），
/// `build_ms` 为 ② 段命令组装，`eval_ms` 为 ④.65 屏幕阴影遮罩求值。
#[derive(Clone, Copy, Debug, Default)]
pub struct ShadowGpuTimings {
    pub depth_total_ms: f32,
    pub build_ms: f32,
    pub c0_ms: f32,
    pub c1_ms: f32,
    pub c2_ms: f32,
    pub c3_ms: f32,
    pub eval_ms: f32,
}

/// GI 五段 GPU 计时（毫秒）：前四段首尾相接之和等于 `total_ms`（`GBuffer → SurfaceCache`），
/// `tlas_ms` 独立归因 ② 段光线求交 TLAS 更新耗时。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiGpuTimings {
    pub total_ms: f32,
    pub world_prep_ms: f32,
    pub estimate_ms: f32,
    pub world_filter_ms: f32,
    pub screen_ms: f32,
    pub tlas_ms: f32,
}

/// 单次查池解码出的完整一帧 GPU 分段计时（毫秒），各段区间互不重叠。
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuFrameTimings {
    pub compute_ms: f32,
    pub shadow: ShadowGpuTimings,
    pub gbuffer_ms: f32,
    pub gi: GiGpuTimings,
    pub ssao_ms: f32,
    /// ⑤ 延迟光照合成纯耗时（`ShadowEval → Composite`）。
    pub composite_ms: f32,
    /// ⑤.1 屏幕空间反射纯耗时（`Composite → Ssr`）。
    pub ssr_ms: f32,
    /// ⑤.2 透明前向 + HDR 转只读纯耗时（`Ssr → Lighting`）。
    pub transparent_ms: f32,
    /// 兼容口径汇总：`composite_ms + transparent_ms`（不再误吞 GI/SSAO/阴影求值/SSR）。
    pub lighting_ms: f32,
    pub hiz_ms: f32,
    pub present_ms: f32,
    pub total_ms: f32,
    pub ibl_capture_ms: f32,
    pub rt_tlas_ms: f32,
    pub rt_rays_ms: f32,
}

fn wrapping_timestamp_delta(start: u64, end: u64, mask: u64) -> u64 {
    end.wrapping_sub(start) & mask
}

/// 将 24 个原始硬件时间戳解码为互不重叠的全帧分段计时（纯函数，单测直接校验）。
pub(crate) fn decode_frame_timings(
    raw: &[u64; QUERIES_PER_FRAME as usize],
    mask: u64,
    period_ns: f32,
) -> GpuFrameTimings {
    use TimestampPoint::*;
    let seg = |a: TimestampPoint, b: TimestampPoint| {
        wrapping_timestamp_delta(raw[a as usize], raw[b as usize], mask) as f32 * period_ns / 1.0e6
    };
    let rt_tlas_ms = seg(IblCapture, RayTracingTlas);
    let rt_rays_ms = seg(RayTracingTlas, RayTracingRays);
    let shadow = ShadowGpuTimings {
        depth_total_ms: seg(Compute, Shadow),
        build_ms: seg(ShadowBuildStart, ShadowBuildEnd),
        c0_ms: seg(Compute, ShadowC0),
        c1_ms: seg(ShadowC0, ShadowC1),
        c2_ms: seg(ShadowC1, ShadowC2),
        c3_ms: seg(ShadowC2, Shadow),
        eval_ms: seg(Ssao, ShadowEval),
    };
    let gi = GiGpuTimings {
        total_ms: seg(GBuffer, SurfaceCache),
        world_prep_ms: seg(GBuffer, GiWorldPrep),
        estimate_ms: seg(GiWorldPrep, GiEstimate),
        world_filter_ms: seg(GiEstimate, GiWorldFilter),
        screen_ms: seg(GiWorldFilter, SurfaceCache),
        tlas_ms: rt_tlas_ms,
    };
    let composite_ms = seg(ShadowEval, Composite);
    let ssr_ms = seg(Composite, Ssr);
    let transparent_ms = seg(Ssr, Lighting);
    GpuFrameTimings {
        compute_ms: seg(FrameStart, Compute),
        shadow,
        gbuffer_ms: seg(Shadow, GBuffer),
        gi,
        ssao_ms: seg(SurfaceCache, Ssao),
        composite_ms,
        ssr_ms,
        transparent_ms,
        lighting_ms: composite_ms + transparent_ms,
        hiz_ms: seg(Lighting, HiZ),
        present_ms: seg(HiZ, PostUi),
        total_ms: seg(FrameStart, FrameEnd),
        ibl_capture_ms: seg(FrameStart, IblCapture),
        rt_tlas_ms,
        rt_rays_ms,
    }
}

/// 建 query pool 途中失败时回收已建的 pool。
struct QueryPoolsBuildGuard<'a> {
    device: &'a Device,
    pools: Vec<vk::QueryPool>,
}

impl Drop for QueryPoolsBuildGuard<'_> {
    fn drop(&mut self) {
        for pool in self.pools.drain(..) {
            unsafe { self.device.destroy_query_pool(pool, None) };
        }
    }
}

/// GPU timestamp 计时器：每帧槽一只 query pool，每帧单次 [`Self::fetch_frame`] 取回全部段落。
#[derive(bevy::prelude::Resource)]
pub struct GpuTimer {
    device: Device,
    pools: Vec<vk::QueryPool>,
    period_ns: f32,
    timestamp_mask: u64,
    recorded: [AtomicBool; MAX_FRAMES_IN_FLIGHT],
    /// `false` = 队列族不支持 timestamp，GPU 计时整体停用。
    pub enabled: bool,
    /// 最近一次完整取回的全帧计时缓存：高负载下偶发 `NOT_READY` 时统一回退，避免瞬掉为 0。
    last_frame: Option<GpuFrameTimings>,
}

impl GpuTimer {
    /// 检查队列族 timestamp 支持，每帧槽建一只 TIMESTAMP query pool；不支持时降级停用。
    ///
    /// # Errors
    /// query pool 创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        let valid_bits = unsafe {
            ctx.instance
                .get_physical_device_queue_family_properties(ctx.physical_device)
                [ctx.queue_family_index as usize]
                .timestamp_valid_bits
        };
        let period_ns = ctx.limits().timestamp_period;
        let enabled = valid_bits > 0;
        let timestamp_mask = match valid_bits {
            0 => 0,
            64.. => u64::MAX,
            bits => (1u64 << bits) - 1,
        };
        if !enabled {
            warn!(
                "图形队列族 {valid_bits} 个 timestamp 有效位：GPU 帧计时降级停用（CPU 分段照常），\
                 GPU 区间读数将缺席"
            );
        }
        let pools = if enabled {
            let mut guard = QueryPoolsBuildGuard {
                device: &ctx.device,
                pools: Vec::with_capacity(MAX_FRAMES_IN_FLIGHT),
            };
            for _ in 0..MAX_FRAMES_IN_FLIGHT {
                guard.pools.push(unsafe {
                    ctx.device.create_query_pool(
                        &vk::QueryPoolCreateInfo::default()
                            .query_type(vk::QueryType::TIMESTAMP)
                            .query_count(QUERIES_PER_FRAME),
                        None,
                    )
                }?);
            }
            std::mem::take(&mut guard.pools)
        } else {
            Vec::new()
        };
        bevy::log::info!(
            "GPU 计时就绪：每帧槽 {QUERIES_PER_FRAME} 位 timestamp（{valid_bits} 有效位，period {period_ns} ns）——\
             单次查池解码全帧非重叠分段"
        );
        Ok(Self {
            device: ctx.device.clone(),
            pools,
            period_ns,
            timestamp_mask,
            recorded: std::array::from_fn(|_| AtomicBool::new(false)),
            enabled,
            last_frame: None,
        })
    }

    /// 帧首：重置本槽查询位并写 T0（`record_frame` 开始录制后立即调用）。
    pub fn reset_and_start(&self, command_buffer: vk::CommandBuffer, slot: usize) {
        if !self.enabled {
            return;
        }
        self.recorded[slot].store(true, Ordering::Relaxed);
        unsafe {
            self.device.cmd_reset_query_pool(
                command_buffer,
                self.pools[slot],
                0,
                QUERIES_PER_FRAME,
            );
            self.device.cmd_write_timestamp(
                command_buffer,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                self.pools[slot],
                TimestampPoint::FrameStart as u32,
            );
        }
    }

    /// 段界采样（`BOTTOM_OF_PIPE`）；点位见 [`TimestampPoint`]。
    pub fn mark(&self, command_buffer: vk::CommandBuffer, slot: usize, point: TimestampPoint) {
        if !self.enabled {
            return;
        }
        unsafe {
            self.device.cmd_write_timestamp(
                command_buffer,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                self.pools[slot],
                point as u32,
            );
        }
    }

    /// 单次查池取回本槽全部 GPU 分段计时；停用或未录过返回 `None`，偶发 `NOT_READY` 统一回退最近完整缓存。
    ///
    /// # Errors
    /// `vkGetQueryPoolResults` 返回 `NOT_READY` 之外的设备错误（如设备丢失）。
    pub fn fetch_frame(&mut self, slot: usize) -> Result<Option<GpuFrameTimings>> {
        if !self.enabled || !self.recorded[slot].load(Ordering::Relaxed) {
            return Ok(None);
        }
        let mut raw = [0u64; QUERIES_PER_FRAME as usize];
        // 坑：不加 QUERY_RESULT_WAIT——对 reset 过但没执行的查询它会永久阻塞。
        let ready = unsafe {
            match self.device.get_query_pool_results(
                self.pools[slot],
                0,
                &mut raw,
                vk::QueryResultFlags::TYPE_64,
            ) {
                Ok(()) => true,
                Err(vk::Result::NOT_READY) => false,
                Err(e) => return Err(e.into()),
            }
        };
        if !ready || raw.iter().all(|&t| t == 0) {
            return Ok(self.last_frame);
        }
        let timings = decode_frame_timings(&raw, self.timestamp_mask, self.period_ns);
        self.last_frame = Some(timings);
        Ok(Some(timings))
    }
}

impl Drop for GpuTimer {
    fn drop(&mut self) {
        // 不等 GPU：退出时 teardown_vulkan 已先 device_wait_idle。
        for pool in &self.pools {
            unsafe { self.device.destroy_query_pool(*pool, None) };
        }
    }
}

/// 段界打点器：cb 与帧槽固定，队列族不支持 timestamp（`timer` 为 `None`）时静默跳过。
pub(crate) struct FrameMark<'a> {
    pub(crate) cb: vk::CommandBuffer,
    pub(crate) slot: usize,
    pub(crate) timer: Option<&'a GpuTimer>,
}

impl FrameMark<'_> {
    pub(crate) fn mark(&self, point: TimestampPoint) {
        if let Some(timer) = self.timer {
            timer.mark(self.cb, self.slot, point);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_delta_wraps_at_device_valid_width() {
        let mask = (1u64 << 36) - 1;
        assert_eq!(wrapping_timestamp_delta(mask - 2, 3, mask), 6);
        assert_eq!(wrapping_timestamp_delta(u64::MAX - 2, 3, u64::MAX), 6);
    }

    #[test]
    fn decode_frame_timings_separates_composite_and_transparent_without_overlap() {
        // period = 1_000_000 ns → 1 tick = 1.0 ms，便于精确断言
        let mut raw = [0u64; QUERIES_PER_FRAME as usize];
        let mut t = 100u64;
        let ordered = [
            (TimestampPoint::FrameStart, 0),
            (TimestampPoint::IblCapture, 1),
            (TimestampPoint::RayTracingTlas, 2),
            (TimestampPoint::RayTracingRays, 1),
            (TimestampPoint::ShadowBuildStart, 1),
            (TimestampPoint::ShadowBuildEnd, 2),
            (TimestampPoint::Compute, 3),
            (TimestampPoint::ShadowC0, 2),
            (TimestampPoint::ShadowC1, 1),
            (TimestampPoint::ShadowC2, 1),
            (TimestampPoint::Shadow, 1),
            (TimestampPoint::GBuffer, 4),
            (TimestampPoint::GiWorldPrep, 2),
            (TimestampPoint::GiEstimate, 5),
            (TimestampPoint::GiWorldFilter, 2),
            (TimestampPoint::SurfaceCache, 3),
            (TimestampPoint::Ssao, 2),
            (TimestampPoint::ShadowEval, 3),
            (TimestampPoint::Composite, 4),
            (TimestampPoint::Ssr, 6),
            (TimestampPoint::Lighting, 2),
            (TimestampPoint::HiZ, 1),
            (TimestampPoint::PostUi, 3),
            (TimestampPoint::FrameEnd, 1),
        ];
        for (pt, dt) in ordered {
            t += dt;
            raw[pt as usize] = t;
        }
        let g = decode_frame_timings(&raw, u64::MAX, 1.0e6);
        assert_eq!(g.gi.total_ms, 12.0);
        assert_eq!(g.ssao_ms, 2.0);
        assert_eq!(g.shadow.eval_ms, 3.0);
        assert_eq!(g.composite_ms, 4.0);
        assert_eq!(g.ssr_ms, 6.0);
        assert_eq!(g.transparent_ms, 2.0);
        assert_eq!(g.lighting_ms, 6.0); // composite(4) + transparent(2), 不再包含 GI/SSAO/ShadowEval/SSR
                                        // GBuffer(T4) → Lighting(T6) 总长 = 12 + 2 + 3 + 4 + 6 + 2 = 29，等于六段互不重叠之和
        let gbuffer_to_lighting = g.gi.total_ms
            + g.ssao_ms
            + g.shadow.eval_ms
            + g.composite_ms
            + g.ssr_ms
            + g.transparent_ms;
        assert_eq!(gbuffer_to_lighting, 29.0);
        assert_eq!(g.total_ms, (t - 100) as f32);
    }
}
