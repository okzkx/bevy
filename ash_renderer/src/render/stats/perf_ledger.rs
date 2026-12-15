//! GPU timestamp 计时与帧样本账。每帧槽一只 TIMESTAMP query pool（[`QUERIES_PER_FRAME`] = 24 位），
//! 帧内写 24 个 timestamp（T0–T23），下一轮该槽 fence 等完后取回。池位宽必须等于实际写入数：
//! reset 过但没写的查询位会让 `get_query_pool_results` 报 NOT_READY，整槽读数全丢（踩过）。
//!
//! 采样阶段：T0 用 TOP_OF_PIPE；其余用 BOTTOM_OF_PIPE，等记录序之前的命令全部走完才写。
//! 坑：段界若用 TOP_OF_PIPE，timestamp 不等前面的工作，段间屏障也约束不到它，读数会系统性
//! 偏小甚至挪到相邻段。
//!
//! | 位 | 采样点 | 区间（到上一位） |
//! |---|---|---|
//! | T0 | 进场屏障前、compute 段前 | 原点 |
//! | T1 | IBL 烘焙（捕获/SH/预滤波）后 | IBL 捕获（T0→T1，不入 compute 区间） |
//! | T2 | compute 段（剔除/遮挡/LOD/组装/光源列表/透明）后 | compute（含 IBL 捕获） |
//! | T3 | shadow depth pass 后 | shadow |
//! | T4 | G-buffer pass 后 | G-buffer |
//! | T5 | ④.5 表面缓存（滚动/淘汰/整理/播种）后 | 表面缓存（T5 单列，`fetch_gi` 取） |
//! | T6 | 合成 + 透明层后 | 合成（含透明） |
//! | T7 | Hi-Z 归约后 | Hi-Z 构建 |
//! | T8 | Bloom/tonemap/SMAA/neighborhood + UI 后 | 后处理 + UI |
//! | T9 | end_command_buffer 前 | 尾段（不入账）；全帧取 T0→T9 |
//! | T10 | ② 段 TLAS 组装/构建 + 屏障后 | 光线求交 TLAS（T10 单列，`fetch_ray_tracing` 取） |
//! | T11 | ② 段调试图主射线后 | 光线求交射线（T11 单列，`fetch_ray_tracing` 取） |
//! | T12 | 屏幕空间环境光遮蔽 dispatch 后 | SSAO（T5→T12 单列，`fetch` 第 10 维） |
//! | T13 | 合成 pass（不含透明层）后 | 合成（T5→T13，供 SSR 段独立成段） |
//! | T14 | 屏幕空间反射（拷贝 + 步进 + 反光合成）后 | SSR（T13→T14 单列，`fetch` 第 11 维） |
//! | T15 | ④.5 GI 世界侧准备（滚动/淘汰/整理/播种/自发光/光源）后 | GI 世界准备（T4→T15） |
//! | T16 | ④.5 GI 辐射估计 + bounce 申请后 | GI 辐射估计（T15→T16） |
//! | T17 | ④.5 GI 世界侧空间/时域滤波后 | GI 世界滤波（T16→T17）；屏幕链取 T17→T5 |
//! | T18 | ② 段 shadow_build 之前 | shadow 命令组装起点 |
//! | T19 | ② 段 shadow_build 之后 | shadow 命令组装（T18→T19） |
//! | T20 | ③ 段 shadow 级联 0 之后 | shadow 级联 0（T2→T20） |
//! | T21 | ③ 段 shadow 级联 1 之后 | shadow 级联 1（T20→T21） |
//! | T22 | ③ 段 shadow 级联 2 之后 | shadow 级联 2（T21→T22）；级联 3 取 T22→T3 |
//! | T23 | ④.7 屏幕阴影遮罩（ScreenShadow）后 | 屏幕阴影求值（T12→T23） |
//!
//! timestamp 只用于诊断：队列族 `timestamp_valid_bits == 0` 时降级停用（warn 一次），不阻断渲染。
//!
//! [`PerfLedger`] 是帧样本环形账（CPU 各段 + GPU 区间 + 规模读数），分位数按需现算。BRP
//! `perf_stats`/`perf_samples` 与 egui 面板都从这里取数。读数只用于观测，不得用帧时间决定画什么。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

use ash::{vk, Device};
use bevy::log::warn;

use crate::common::error::Result;

use crate::render::Context;

fn wrapping_timestamp_delta(start: u64, end: u64, mask: u64) -> u64 {
    end.wrapping_sub(start) & mask
}

/// 每帧槽查询位数（= 实际写入的 T0..T23 数；见模块注释的位宽约束）。
pub(crate) const QUERIES_PER_FRAME: u32 = 24;

/// timestamp 采样点位：变体名 = 该点收尾的段，数值 = query pool 内槽位号。
/// 各点位在录制体里的落位见模块注释表。
#[derive(Clone, Copy, Debug)]
pub enum TimestampPoint {
    /// 原点：进场屏障前、compute 段前（TOP_OF_PIPE，见 [`GpuTimer::reset_and_start`]）。
    FrameStart = 0,
    /// IBL 烘焙（捕获 → SH → 预滤波）结束；不烘焙的帧它 ≈ FrameStart。
    IblCapture = 1,
    /// compute 段（剔除/遮挡/LOD/组装/光源列表/透明）结束（含 IBL 烘焙）。
    Compute = 2,
    /// shadow depth pass 结束。
    Shadow = 3,
    /// G-buffer pass 结束。
    GBuffer = 4,
    /// ④.5 段表面缓存（滚动/淘汰/整理/播种）结束；GI 关的帧 ≈ GBuffer。
    SurfaceCache = 5,
    /// 合成 + 透明层结束。
    Lighting = 6,
    /// Hi-Z 归约结束。
    HiZ = 7,
    /// 后处理 + UI（Bloom/tonemap/SMAA/neighborhood + UI）结束。
    PostUi = 8,
    /// 全帧结束（end_command_buffer 前，不入账；全帧取 FrameStart→FrameEnd）。
    FrameEnd = 9,
    /// ② 段光线求交：BLAS 待建 + TLAS 组装/构建 + 两条屏障结束（光线求交关的帧 ≈ IblCapture）。
    RayTracingTlas = 10,
    /// ② 段光线求交：调试图主射线 dispatch 结束（光线求交关的帧 ≈ RayTracingTlas）。
    RayTracingRays = 11,
    /// 屏幕空间环境光遮蔽（半分辨率 dispatch + 全分辨率上采样）结束；SSAO 关的帧 ≈ SurfaceCache。
    Ssao = 12,
    /// 合成 pass（G-buffer 光照写 HDR）结束、透明层之前。
    Composite = 13,
    /// 屏幕空间反射（HDR 拷贝 + 半分辨率步进 + 反光合成）结束；SSR 关的帧 ≈ Composite。
    Ssr = 14,
    /// ④.5 GI 世界侧准备（滚动/淘汰/整理/播种/自发光/光源）结束；GI 关/冻结 ≈ GBuffer。
    GiWorldPrep = 15,
    /// ④.5 GI 辐射估计 + bounce 申请结束；不估的帧 ≈ GiWorldPrep。
    GiEstimate = 16,
    /// ④.5 GI 世界侧空间/时域滤波结束；不滤波的帧 ≈ GiEstimate；屏幕链 = GiWorldFilter→SurfaceCache。
    GiWorldFilter = 17,
    /// ② 段 shadow 命令组装开始。
    ShadowBuildStart = 18,
    /// ② 段 shadow 命令组装结束。
    ShadowBuildEnd = 19,
    /// ③ 段 shadow 级联 0 结束；跳过帧 ≈ Compute。
    ShadowC0 = 20,
    /// ③ 段 shadow 级联 1 结束；跳过帧 ≈ ShadowC0。
    ShadowC1 = 21,
    /// ③ 段 shadow 级联 2 结束；跳过帧 ≈ ShadowC1；级联 3 = ShadowC2→Shadow。
    ShadowC2 = 22,
    /// 屏幕阴影遮罩（ScreenShadow）结束；未独立或关档帧 ≈ Ssao。
    ShadowEval = 23,
}

/// 阴影六段 GPU 计时（毫秒）：`c0..c3` 首尾相接之和等于 `depth_total_ms`（Compute → Shadow），
/// `build_ms` 为 ② 段命令组装，`eval_ms` 为屏幕阴影遮罩求值。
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

/// GI 五段 GPU 计时（毫秒）：前四段首尾相接之和等于 `total_ms`（GBuffer → SurfaceCache），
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

/// 一帧的计量样本：CPU 分段 + GPU 区间 + 规模读数，全部毫秒。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameSample {
    /// 相邻两次 draw_frame 起点的墙钟间隔（含 Update 调度、winit 与 draw_frame 全部），减去
    /// 下面各段即 draw_frame 之外的耗时。
    pub frame_wall_ms: f32,
    pub wait_slot_ms: f32,
    pub acquire_ms: f32,
    /// DrawList 组装（`drawlist::assemble`）。
    pub assemble_ms: f32,
    /// 帧准备 rings 四段之和（装配前置 → model/material/presence/lod 四环写入）。
    pub rings_ms: f32,
    /// 环段第一段：装配日志/光源 gather/IBL/AABB/shadow UBO（含前置准备）。
    pub rings_shadow_ms: f32,
    /// 环段第二段：post UBO 与 cluster 写入。
    pub rings_cluster_ms: f32,
    /// 环段第三段：transparent 清理、GI 准备与 frame UBO。
    pub rings_prepare_gi_ms: f32,
    /// 环段第四段：model/material/presence/lod 四环写入。
    pub rings_tables_ms: f32,
    /// 录制 + 提交（`record_frame` 全程）。
    pub record_submit_ms: f32,
    /// present 调用本身（不等于上屏时刻）。
    pub present_ms: f32,
    /// 上述 CPU 各段合计。
    pub cpu_total_ms: f32,
    pub gpu_compute_ms: f32,
    /// shadow depth pass（四级联总计）。
    pub gpu_shadow_ms: f32,
    /// ② 段 shadow 剔除与命令组装。
    pub gpu_shadow_build_ms: f32,
    /// ③ 段 shadow 级联 0 深度光栅化。
    pub gpu_shadow_c0_ms: f32,
    /// ③ 段 shadow 级联 1 深度光栅化。
    pub gpu_shadow_c1_ms: f32,
    /// ③ 段 shadow 级联 2 深度光栅化。
    pub gpu_shadow_c2_ms: f32,
    /// ③ 段 shadow 级联 3 深度光栅化。
    pub gpu_shadow_c3_ms: f32,
    /// 屏幕阴影遮罩求值（ScreenShadow Pass）。
    pub gpu_shadow_eval_ms: f32,
    /// G-buffer pass。
    pub gpu_gbuffer_ms: f32,
    /// 合成（光照 + 透明层）。
    pub gpu_lighting_ms: f32,
    /// Hi-Z 金字塔构建。
    pub gpu_hiz_ms: f32,
    /// ④.5 段表面缓存总计（GBuffer→SurfaceCache）；GI 关/冻结 ≈ 0。
    pub gpu_gi_ms: f32,
    /// ④.5 GI 世界侧准备（滚动/淘汰/整理/播种/自发光/光源）。
    pub gpu_gi_world_prep_ms: f32,
    /// ④.5 GI 辐射估计 + bounce 申请。
    pub gpu_gi_estimate_ms: f32,
    /// ④.5 GI 世界侧空间/时域滤波。
    pub gpu_gi_world_filter_ms: f32,
    /// ④.5 GI 屏幕消费链（gather/去噪/上采样）。
    pub gpu_gi_screen_ms: f32,
    /// ② 段 TLAS 更新耗时（GI 侧独立归因，与 `gpu_ray_tracing_tlas_ms` 同源）。
    pub gpu_gi_tlas_ms: f32,
    /// 屏幕空间环境光遮蔽两 dispatch；SSAO 关的帧 ≈ 0。
    pub gpu_ssao_ms: f32,
    /// 屏幕空间反射（HDR 拷贝 + 步进 + 反光合成）；SSR 关的帧 ≈ 0。
    pub gpu_ssr_ms: f32,
    /// IBL 烘焙（捕获 + SH 投影/归约/自检 + 预滤波）；不烘焙的帧 ≈ 0。
    pub gpu_ibl_capture_ms: f32,
    /// ② 段 TLAS 组装/构建（含屏障）；光线求交关的帧 ≈ 0。
    pub gpu_ray_tracing_tlas_ms: f32,
    /// ② 段调试图主射线；光线求交关的帧 ≈ 0。
    pub gpu_ray_tracing_rays_ms: f32,
    /// 后处理 + UI（Bloom/tonemap/SMAA/neighborhood + UI）。
    pub gpu_present_ms: f32,
    /// T0→T7 全帧。
    pub gpu_total_ms: f32,
    /// 在场行数（= GPU 命令条数）与剔除后可见数。
    pub instance_rows: u32,
    pub visible_rows: u32,
}

/// 帧样本环形账（draw_frame 每帧 push，满 [`Self::CAPACITY`] 挤掉最旧）。
///
/// 坑：容量用常量而不存字段。曾经容量是字段，宿主 `init_resource` 走 Default 时归 0，裁剪
/// 条件永不成立，账无界增长，调试窗逐帧排序越来越慢，FPS 持续恶化。
#[derive(bevy::prelude::Resource)]
pub struct PerfLedger {
    samples: VecDeque<FrameSample>,
    /// 上一帧 draw_frame 起点（首帧为 None，间隔记 0）。
    last_frame_start: Option<std::time::Instant>,
}

impl Default for PerfLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl PerfLedger {
    /// 环形窗口容量（帧）。
    const CAPACITY: usize = 2048;

    pub fn new() -> Self {
        Self {
            samples: VecDeque::with_capacity(Self::CAPACITY),
            last_frame_start: None,
        }
    }

    /// draw_frame 开头调用：返回距上一帧起点的墙钟毫秒（首帧 0）并刷新起点。
    pub fn mark_frame_start(&mut self) -> f32 {
        let now = std::time::Instant::now();
        let wall = self
            .last_frame_start
            .map_or(0.0, |t| (now - t).as_secs_f32() * 1000.0);
        self.last_frame_start = Some(now);
        wall
    }

    pub fn push(&mut self, sample: FrameSample) {
        if self.samples.len() == Self::CAPACITY {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// 全窗口样本副本。
    pub fn snapshot(&self) -> Vec<FrameSample> {
        self.samples.iter().copied().collect()
    }

    /// 最近一帧样本；空账返回 `None`。
    #[must_use]
    pub fn latest(&self) -> Option<&FrameSample> {
        self.samples.back()
    }

    /// 某字段的分位数（最近秩：排序后取第 ceil(p×n) 个）；无样本返回 None。
    pub fn percentile(&self, p: f32, field: impl Fn(&FrameSample) -> f32) -> Option<f32> {
        self.percentiles(&[p], field).pop().flatten()
    }

    /// 同一字段一次排序取多个分位数（调试窗每帧取多个，逐个调 [`Self::percentile`] 会重复排序）。
    pub fn percentiles(&self, ps: &[f32], field: impl Fn(&FrameSample) -> f32) -> Vec<Option<f32>> {
        let mut values: Vec<f32> = self.samples.iter().map(field).collect();
        if values.is_empty() {
            return vec![None; ps.len()];
        }
        values.sort_by(f32::total_cmp);
        ps.iter()
            .map(|&p| {
                let rank = ((p * values.len() as f32).ceil() as usize).clamp(1, values.len());
                Some(values[rank - 1])
            })
            .collect()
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

/// GPU timestamp 计时器：每帧槽一只 query pool，槽内 [`QUERIES_PER_FRAME`] 位逐帧重写。
#[derive(bevy::prelude::Resource)]
pub struct GpuTimer {
    device: Device,
    pools: Vec<vk::QueryPool>,
    /// 设备 `timestampPeriod`（ns/刻度）。
    period_ns: f32,
    /// 计数器有效位掩码（硬件计数器可能早于 u64 回绕）。
    timestamp_mask: u64,
    /// 各槽是否录制过至少一轮；没录过的槽 fetch 直接返回 None。用 AtomicBool 是因为
    /// Resource 须 Sync（录制是单线程，没有竞争）。
    recorded: [AtomicBool; crate::render::MAX_FRAMES_IN_FLIGHT],
    /// false = 队列族不支持 timestamp，GPU 计时整体停用。
    pub enabled: bool,
    /// 最近一次完整取回的 GI 五段计时缓存：高负载下偶发 NOT_READY 时不向控制面回吐 0.0。
    last_gi_breakdown: Option<GiGpuTimings>,
    /// 最近一次完整取回的阴影六段计时缓存。
    last_shadow_breakdown: Option<ShadowGpuTimings>,
}

impl GpuTimer {
    /// 检查队列族 timestamp 支持，每帧槽建一只 TIMESTAMP query pool；不支持时
    /// `enabled=false`，不阻断渲染。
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
        // 坑：新建的查询处于未初始化状态，不能直接取结果（VUID-09401）；创建期 host reset 需要
        // hostQueryReset feature（否则 VUID-02665）。所以靠 recorded：每槽首次取结果必在它首次
        // 录制（cmd_reset_query_pool）之后。
        let pools = if enabled {
            let mut guard = QueryPoolsBuildGuard {
                device: &ctx.device,
                pools: Vec::with_capacity(crate::render::MAX_FRAMES_IN_FLIGHT),
            };
            for _ in 0..crate::render::MAX_FRAMES_IN_FLIGHT {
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
             compute/shadow/G-buffer/合成/Hi-Z/blit/尾段七区间 + 全帧随 fence 取回"
        );
        Ok(Self {
            device: ctx.device.clone(),
            pools,
            period_ns,
            timestamp_mask,
            recorded: std::array::from_fn(|_| AtomicBool::new(false)),
            enabled,
            last_gi_breakdown: None,
            last_shadow_breakdown: None,
        })
    }

    /// 帧首：重置本槽查询位并写 T0（record_frame 开始录制后立即调用）。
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

    /// 段界采样（BOTTOM_OF_PIPE，理由见模块注释）；点位见 [`TimestampPoint`]。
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

    /// 读取本槽全部原始 timestamp；停用、未录过、NOT_READY 或全 0 返回 None。
    ///
    /// 坑：不加 QUERY_RESULT_WAIT——对 reset 过但没执行的查询它会永久阻塞（曾因此挂死）。
    /// fence 已保证上轮结果写完；NOT_READY 按无读数处理。
    fn fetch_raw(&self, slot: usize) -> Result<Option<[u64; QUERIES_PER_FRAME as usize]>> {
        if !self.enabled || !self.recorded[slot].load(Ordering::Relaxed) {
            return Ok(None);
        }
        let mut raw = [0u64; QUERIES_PER_FRAME as usize];
        unsafe {
            match self.device.get_query_pool_results(
                self.pools[slot],
                0,
                &mut raw,
                vk::QueryResultFlags::TYPE_64,
            ) {
                Ok(()) => {}
                Err(vk::Result::NOT_READY) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        if raw.iter().all(|&t| t == 0) {
            return Ok(None);
        }
        Ok(Some(raw))
    }

    fn span_ms(&self, raw: &[u64; QUERIES_PER_FRAME as usize], a: TimestampPoint, b: TimestampPoint) -> f32 {
        wrapping_timestamp_delta(raw[a as usize], raw[b as usize], self.timestamp_mask) as f32
            * self.period_ns
            / 1.0e6
    }

    /// 取本槽上一轮的时间戳，换算成 7 段（T0→T2 … T8→T9）+ 全帧 T0→T9 + IBL 捕获
    /// （T0→T1）+ SSAO（T5→T12）+ SSR（T13→T14），共 11 项毫秒。表面缓存段（T4→T5）及
    /// 五段子计时在 [`Self::fetch_gi_breakdown`]。须在本槽 fence 等完后调用。
    ///
    /// # Errors
    /// 取结果失败（如设备丢失）。
    pub fn fetch(&mut self, slot: usize) -> Result<Option<[f32; 11]>> {
        let Some(raw) = self.fetch_raw(slot)? else {
            return Ok(None);
        };
        use TimestampPoint::*;
        let seg = |a: TimestampPoint, b: TimestampPoint| self.span_ms(&raw, a, b);
        Ok(Some([
            seg(FrameStart, Compute),
            seg(Compute, Shadow),
            seg(Shadow, GBuffer),
            seg(GBuffer, Lighting),
            seg(Lighting, HiZ),
            seg(HiZ, PostUi),
            seg(PostUi, FrameEnd),
            seg(FrameStart, FrameEnd),
            seg(FrameStart, IblCapture),
            seg(SurfaceCache, Ssao),
            seg(Composite, Ssr),
        ]))
    }

    /// 取本槽 GI 总计与五段子计时（毫秒）。停用或从未录制过返回 None；高负载下若本槽偶发
    /// NOT_READY，回退至最近一次完整取回的缓存值避免读数瞬掉为 0。
    ///
    /// # Errors
    /// 取结果失败（如设备丢失）。
    pub fn fetch_gi_breakdown(&mut self, slot: usize) -> Result<Option<GiGpuTimings>> {
        let Some(raw) = self.fetch_raw(slot)? else {
            return Ok(self.last_gi_breakdown);
        };
        use TimestampPoint::*;
        let seg = |a: TimestampPoint, b: TimestampPoint| self.span_ms(&raw, a, b);
        let timings = GiGpuTimings {
            total_ms: seg(GBuffer, SurfaceCache),
            world_prep_ms: seg(GBuffer, GiWorldPrep),
            estimate_ms: seg(GiWorldPrep, GiEstimate),
            world_filter_ms: seg(GiEstimate, GiWorldFilter),
            screen_ms: seg(GiWorldFilter, SurfaceCache),
            tlas_ms: seg(IblCapture, RayTracingTlas),
        };
        self.last_gi_breakdown = Some(timings);
        Ok(Some(timings))
    }

    /// 取本槽阴影六段子计时（毫秒）。停用或从未录制过返回 None；高负载下偶发 NOT_READY 回退缓存。
    ///
    /// # Errors
    /// 取结果失败（如设备丢失）。
    pub fn fetch_shadow_breakdown(&mut self, slot: usize) -> Result<Option<ShadowGpuTimings>> {
        let Some(raw) = self.fetch_raw(slot)? else {
            return Ok(self.last_shadow_breakdown);
        };
        use TimestampPoint::*;
        let seg = |a: TimestampPoint, b: TimestampPoint| self.span_ms(&raw, a, b);
        let timings = ShadowGpuTimings {
            depth_total_ms: seg(Compute, Shadow),
            build_ms: seg(ShadowBuildStart, ShadowBuildEnd),
            c0_ms: seg(Compute, ShadowC0),
            c1_ms: seg(ShadowC0, ShadowC1),
            c2_ms: seg(ShadowC1, ShadowC2),
            c3_ms: seg(ShadowC2, Shadow),
            eval_ms: seg(Ssao, ShadowEval),
        };
        self.last_shadow_breakdown = Some(timings);
        Ok(Some(timings))
    }

    /// 取本槽的表面缓存总计毫秒（GBuffer→SurfaceCache）。停用、该槽没录过或结果未就绪
    /// 返回 None。
    ///
    /// # Errors
    /// 取结果失败（如设备丢失）。
    pub fn fetch_gi(&mut self, slot: usize) -> Result<Option<f32>> {
        Ok(self.fetch_gi_breakdown(slot)?.map(|t| t.total_ms))
    }

    /// 取本槽的光线求交两段毫秒（IblCapture→RayTracingTlas、RayTracingTlas→RayTracingRays）。
    ///
    /// # Errors
    /// 取结果失败（如设备丢失）。
    pub fn fetch_ray_tracing(&mut self, slot: usize) -> Result<Option<[f32; 2]>> {
        let Some(raw) = self.fetch_raw(slot)? else {
            return Ok(None);
        };
        use TimestampPoint::*;
        Ok(Some([
            self.span_ms(&raw, IblCapture, RayTracingTlas),
            self.span_ms(&raw, RayTracingTlas, RayTracingRays),
        ]))
    }
}

impl Drop for GpuTimer {
    fn drop(&mut self) {
        // 不等 GPU：退出时 teardown_vulkan 已先 device_wait_idle
        for pool in &self.pools {
            unsafe { self.device.destroy_query_pool(*pool, None) };
        }
    }
}

/// 段界打点器：cb 与帧槽固定，只差打哪个点。队列族不支持 timestamp（`timer` 为
/// None）时静默跳过。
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
    use super::wrapping_timestamp_delta;

    #[test]
    fn timestamp_delta_wraps_at_device_valid_width() {
        let mask = (1u64 << 36) - 1;
        assert_eq!(wrapping_timestamp_delta(mask - 2, 3, mask), 6);
        assert_eq!(wrapping_timestamp_delta(u64::MAX - 2, 3, u64::MAX), 6);
    }
}
