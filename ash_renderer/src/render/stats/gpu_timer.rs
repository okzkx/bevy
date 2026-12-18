//! GPU timestamp 计时器：每帧槽一只 TIMESTAMP query pool（[`QUERIES_PER_FRAME`] = 24 位），
//! 帧内按**严格递增执行序**写 24 个 timestamp（T0–T23），下一轮该槽 fence 等完后由
//! [`GpuTimer::fetch_frame`] **单次** `vkGetQueryPoolResults` 取回全部段落并统一维护
//! `NOT_READY` 回退缓存。
//!
//! 池位宽必须等于实际写入数：reset 过但没写的查询位会让 `get_query_pool_results` 报
//! `NOT_READY`，整槽读数全丢。[`FrameMark`] 内置递增游标，凡可选子段跳过时自动在当前
//! 命令缓冲位置补齐被越过的占位时间戳（使跳过段耗时恒为 `0.0 ms` 且永不缺位）。
//! 采样阶段：T0 用 `TOP_OF_PIPE`；其余用 `BOTTOM_OF_PIPE`。
//!
//! | 位 | 采样点 | 录制阶段 | 精确分段口径 |
//! |---|---|---|---|
//! | T0 | `FrameStart` | ① 帧首进场 | 原点（`TOP_OF_PIPE`） |
//! | T1 | `IblCapture` | ② 前置计算 | IBL 烘焙（`T0→T1`） |
//! | T2 | `RayTracingTlas` | ② 前置计算 | 光追 TLAS 构建（`T1→T2`） |
//! | T3 | `RayTracingRays` | ② 前置计算 | 光追调试主射线（`T2→T3`） |
//! | T4 | `ShadowBuildStart` | ② 前置计算 | 阴影命令组装起点 |
//! | T5 | `ShadowBuildEnd` | ② 前置计算 | 阴影命令组装（`T4→T5`） |
//! | T6 | `Compute` | ② 前置计算 | 前置计算总计（`T0→T6`） |
//! | T7 | `ShadowC0` | ③ 阴影深度 | 级联 0（`T6→T7`） |
//! | T8 | `ShadowC1` | ③ 阴影深度 | 级联 1（`T7→T8`） |
//! | T9 | `ShadowC2` | ③ 阴影深度 | 级联 2（`T8→T9`） |
//! | T10 | `Shadow` | ③ 阴影深度 | 级联 3（`T9→T10`）；阴影深度总计（`T6→T10`） |
//! | T11 | `GBuffer` | ④ 几何 G-buffer | G-buffer（`T10→T11`） |
//! | T12 | `GiWorldPrep` | ⑤ 屏幕前光照 | GI 世界准备（`T11→T12`） |
//! | T13 | `GiEstimate` | ⑤ 屏幕前光照 | GI 辐射估计（`T12→T13`） |
//! | T14 | `GiWorldFilter` | ⑤ 屏幕前光照 | GI 世界滤波（`T13→T14`） |
//! | T15 | `SurfaceCache` | ⑤ 屏幕前光照 | GI 屏幕链（`T14→T15`）；GI 总计（`T11→T15`） |
//! | T16 | `Ssao` | ⑤ 屏幕前光照 | SSAO（`T15→T16`） |
//! | T17 | `ShadowEval` | ⑤ 屏幕前光照 | 屏幕阴影遮罩（`T16→T17`） |
//! | T18 | `Composite` | ⑥ 主着色与反射 | **延迟合成纯耗时（`T17→T18`）** |
//! | T19 | `Ssr` | ⑥ 主着色与反射 | SSR（`T18→T19`） |
//! | T20 | `Lighting` | ⑦ 透明前向 | **透明前向 + HDR 转只读纯耗时（`T19→T20`）** |
//! | T21 | `HiZ` | ⑧ Hi-Z 归约 | Hi-Z 深度金字塔构建（`T20→T21`） |
//! | T22 | `PostUi` | ⑨⑩ 后处理与界面 | 后处理 + 调试叠层 + UI（`T21→T22`） |
//! | T23 | `FrameEnd` | ⑪ 出场提交 | 尾段（`T22→T23`）；全帧总计（`T0→T23`） |

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use ash::{vk, Device};
use bevy::log::warn;

use crate::common::error::Result;
use crate::render::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};

/// 每帧槽查询位数（= 实际写入的 T0..T23 数）。
pub(crate) const QUERIES_PER_FRAME: u32 = 24;

/// timestamp 采样点位：严格按真实 GPU 执行序单调递增（`0..=23`），变体名 = 该点收尾的段。
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TimestampPoint {
    /// ① 帧首原点：进场屏障前（`TOP_OF_PIPE`）。
    FrameStart = 0,
    /// ② 前置计算：IBL 烘焙结束。
    IblCapture = 1,
    /// ② 前置计算：光线求交 BLAS/TLAS 构建与屏障结束。
    RayTracingTlas = 2,
    /// ② 前置计算：光线求交调试图主射线结束。
    RayTracingRays = 3,
    /// ② 前置计算：阴影命令组装起点。
    ShadowBuildStart = 4,
    /// ② 前置计算：阴影命令组装结束。
    ShadowBuildEnd = 5,
    /// ② 前置计算：全部计算子步骤结束。
    Compute = 6,
    /// ③ 阴影深度：级联 0 结束。
    ShadowC0 = 7,
    /// ③ 阴影深度：级联 1 结束。
    ShadowC1 = 8,
    /// ③ 阴影深度：级联 2 结束。
    ShadowC2 = 9,
    /// ③ 阴影深度：级联 3 与阴影深度总段结束。
    Shadow = 10,
    /// ④ 几何 G-buffer 结束。
    GBuffer = 11,
    /// ⑤ 屏幕前光照：GI 世界侧准备结束。
    GiWorldPrep = 12,
    /// ⑤ 屏幕前光照：GI 辐射估计与 bounce 申请结束。
    GiEstimate = 13,
    /// ⑤ 屏幕前光照：GI 世界侧空间/时域滤波结束。
    GiWorldFilter = 14,
    /// ⑤ 屏幕前光照：表面缓存 GI 结束（含屏幕链）。
    SurfaceCache = 15,
    /// ⑤ 屏幕前光照：屏幕空间环境光遮蔽（SSAO）结束。
    Ssao = 16,
    /// ⑤ 屏幕前光照：独立全屏屏幕阴影遮罩（ScreenShadow）结束。
    ShadowEval = 17,
    /// ⑥ 主着色与反射：延迟光照合成 pass 结束（不含 SSR 与透明层）。
    Composite = 18,
    /// ⑥ 主着色与反射：屏幕空间反射（SSR）结束。
    Ssr = 19,
    /// ⑦ 透明前向 + HDR 转只读结束。
    Lighting = 20,
    /// ⑧ Hi-Z 深度金字塔归约结束。
    HiZ = 21,
    /// ⑨⑩ 后处理、调试叠层与界面结束。
    PostUi = 22,
    /// ⑪ 出场提交：全帧结束（`end_command_buffer` 前）。
    FrameEnd = 23,
}

#[cfg(test)]
impl TimestampPoint {
    /// 全量采样点，按严格执行序排列，下标恒等于变体值。
    pub const ALL: [Self; QUERIES_PER_FRAME as usize] = [
        Self::FrameStart,
        Self::IblCapture,
        Self::RayTracingTlas,
        Self::RayTracingRays,
        Self::ShadowBuildStart,
        Self::ShadowBuildEnd,
        Self::Compute,
        Self::ShadowC0,
        Self::ShadowC1,
        Self::ShadowC2,
        Self::Shadow,
        Self::GBuffer,
        Self::GiWorldPrep,
        Self::GiEstimate,
        Self::GiWorldFilter,
        Self::SurfaceCache,
        Self::Ssao,
        Self::ShadowEval,
        Self::Composite,
        Self::Ssr,
        Self::Lighting,
        Self::HiZ,
        Self::PostUi,
        Self::FrameEnd,
    ];
}

/// 阴影六段 GPU 计时（毫秒）：`c0..c3` 首尾相接之和等于 `depth_total_ms`（`Compute → Shadow`），
/// `build_ms` 为 ② 段命令组装，`eval_ms` 为 ⑤ 段屏幕阴影遮罩求值。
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
    /// ⑥ 延迟光照合成纯耗时（`ShadowEval → Composite`）。
    pub composite_ms: f32,
    /// ⑥ 屏幕空间反射纯耗时（`Composite → Ssr`）。
    pub ssr_ms: f32,
    /// ⑦ 透明前向 + HDR 转只读纯耗时（`Ssr → Lighting`）。
    pub transparent_ms: f32,
    /// 兼容口径汇总：`composite_ms + transparent_ms`（不含 GI/SSAO/阴影求值/SSR）。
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

/// 推进递增时间戳游标并返回需要写入的连续槽位半开区间 `[start, end_exclusive)`。
///
/// 若 `target` 已被写过（非递增误调）则返回空区间，避免重复覆写。
#[must_use]
fn advance_cursor(next_cursor: &mut u32, target: u32) -> std::ops::Range<u32> {
    let start = *next_cursor;
    if target < start {
        return 0..0;
    }
    let end = target + 1;
    *next_cursor = end;
    start..end
}

/// 将 24 个原始硬件时间戳解码为互不重叠的全帧分段计时（纯函数，单测直接校验）。
pub(crate) fn decode_frame_timings(
    raw: &[u64; QUERIES_PER_FRAME as usize],
    mask: u64,
    period_ns: f32,
) -> GpuFrameTimings {
    use TimestampPoint::*;
    let seg = |a: TimestampPoint, b: TimestampPoint| {
        debug_assert!((a as u32) < (b as u32), "时间戳区间必须单调递增: {a:?} -> {b:?}");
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
            "GPU 计时就绪：每帧槽 {QUERIES_PER_FRAME} 位递增 timestamp（{valid_bits} 有效位，period {period_ns} ns）——\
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

    /// 帧首：重置本槽查询位并写 T0（`FrameMark::begin` 自动调用）。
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

    /// 写单个查询槽位（`BOTTOM_OF_PIPE`）。
    fn write_index(&self, command_buffer: vk::CommandBuffer, slot: usize, query: u32) {
        if !self.enabled {
            return;
        }
        unsafe {
            self.device.cmd_write_timestamp(
                command_buffer,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                self.pools[slot],
                query,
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

/// 段界打点器：维护单调递增游标，队列族不支持 timestamp（`timer` 为 `None`）时静默跳过。
///
/// 凡可选子段被跳过而越过中间点位时，[`Self::mark`] 自动在当前命令缓冲位置补写全部被越过的
/// 占位时间戳，保证每帧 24 槽无一缺位，从根源消除手工漏打戳导致的整槽 `NOT_READY`。
pub(crate) struct FrameMark<'a> {
    cb: vk::CommandBuffer,
    slot: usize,
    timer: Option<&'a GpuTimer>,
    next_point: Cell<u32>,
}

impl<'a> FrameMark<'a> {
    /// 帧首启动计时：重置查询池、写 `FrameStart`（T0），将游标推进至 T1。
    pub(crate) fn begin(cb: vk::CommandBuffer, slot: usize, timer: Option<&'a GpuTimer>) -> Self {
        if let Some(timer) = timer {
            timer.reset_and_start(cb, slot);
        }
        Self {
            cb,
            slot,
            timer,
            next_point: Cell::new(1),
        }
    }

    /// 落在指定点位：若之前有可选子段未单独打点，则在当前位置自动补齐中间占位槽位。
    pub(crate) fn mark(&self, point: TimestampPoint) {
        let mut cursor = self.next_point.get();
        let target = point as u32;
        debug_assert!(
            target >= cursor,
            "TimestampPoint 乱序或重复打点: target={point:?}({target}), next_expected={cursor}"
        );
        let range = advance_cursor(&mut cursor, target);
        self.next_point.set(cursor);
        if let Some(timer) = self.timer {
            for q in range {
                timer.write_index(self.cb, self.slot, q);
            }
        }
    }

    /// 幂等兜底推进：若游标尚未跨过 `point`（例如对应独立通道本帧跳过未执行），则补齐占位时间戳；
    /// 若通道内部已精准落点则静默跳过，避免重复打点。
    pub(crate) fn ensure_reached(&self, point: TimestampPoint) {
        if self.next_point.get() <= point as u32 {
            self.mark(point);
        }
    }

    /// 帧尾收官：落 `FrameEnd`（T23）并确保全部 24 槽均已写入。
    pub(crate) fn finish(&self) {
        self.mark(TimestampPoint::FrameEnd);
        debug_assert_eq!(
            self.next_point.get(),
            QUERIES_PER_FRAME,
            "帧尾时间戳槽位未写满"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_points_are_strictly_monotonic_from_zero_to_queries_per_frame() {
        assert_eq!(TimestampPoint::ALL.len(), QUERIES_PER_FRAME as usize);
        for (i, pt) in TimestampPoint::ALL.iter().enumerate() {
            assert_eq!(*pt as usize, i, "TimestampPoint::{pt:?} 槽位号与执行序下标不一致");
        }
    }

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
        let deltas = [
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
        for (pt, dt) in deltas {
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
        assert_eq!(g.lighting_ms, 6.0);
        let gbuffer_to_lighting = g.gi.total_ms
            + g.ssao_ms
            + g.shadow.eval_ms
            + g.composite_ms
            + g.ssr_ms
            + g.transparent_ms;
        assert_eq!(gbuffer_to_lighting, 29.0);
        assert_eq!(g.total_ms, (t - 100) as f32);
    }

    #[test]
    fn skipped_optional_stages_auto_fill_all_24_slots_with_zero_ms() {
        // 模拟关闭 Shadow / GI / SSAO / SSR / Transparent：仅在主干边界推进游标
        let mut cursor = 1u32;
        let mut raw = [0u64; QUERIES_PER_FRAME as usize];
        let mut written = [false; QUERIES_PER_FRAME as usize];
        raw[0] = 10;
        written[0] = true;

        let mut clock = 10u64;
        let mut emit = |pt: TimestampPoint, work_ms: u64| {
            clock += work_ms;
            for q in advance_cursor(&mut cursor, pt as u32) {
                raw[q as usize] = clock;
                written[q as usize] = true;
            }
        };

        emit(TimestampPoint::Compute, 2);
        emit(TimestampPoint::Shadow, 0); // 跳过全部 ShadowC0..C2 + Shadow
        emit(TimestampPoint::GBuffer, 5);
        emit(TimestampPoint::SurfaceCache, 0); // 跳过全部 GiWorldPrep/GiEstimate/GiWorldFilter
        emit(TimestampPoint::Ssao, 0);
        emit(TimestampPoint::ShadowEval, 0);
        emit(TimestampPoint::Composite, 3);
        emit(TimestampPoint::Ssr, 0);
        emit(TimestampPoint::Lighting, 0);
        emit(TimestampPoint::HiZ, 1);
        emit(TimestampPoint::PostUi, 2);
        emit(TimestampPoint::FrameEnd, 1);

        assert_eq!(cursor, QUERIES_PER_FRAME);
        assert!(written.iter().all(|&w| w), "24 个时间戳位必须全部写入，避免 NOT_READY");

        let g = decode_frame_timings(&raw, u64::MAX, 1.0e6);
        assert_eq!(g.compute_ms, 2.0);
        assert_eq!(g.shadow.depth_total_ms, 0.0);
        assert_eq!(g.shadow.c0_ms, 0.0);
        assert_eq!(g.shadow.eval_ms, 0.0);
        assert_eq!(g.gbuffer_ms, 5.0);
        assert_eq!(g.gi.total_ms, 0.0);
        assert_eq!(g.gi.world_prep_ms, 0.0);
        assert_eq!(g.ssao_ms, 0.0);
        assert_eq!(g.composite_ms, 3.0);
        assert_eq!(g.ssr_ms, 0.0);
        assert_eq!(g.transparent_ms, 0.0);
        assert_eq!(g.hiz_ms, 1.0);
        assert_eq!(g.present_ms, 2.0);
        assert_eq!(g.total_ms, 14.0);
    }
}
