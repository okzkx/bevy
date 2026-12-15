//! 帧样本环形账：[`FrameSample`] 记录每帧 CPU 分段（含 F32 `rings_scene_prep` 五子段拆分）、
//! GPU 非重叠区间与规模读数，[`PerfLedger`] 固定容量环形缓存并按需计算分位数。
//! BRP `perf_stats`/`perf_samples` 与 egui 面板共用本账，读数只进观测不参与渲染决策。

use std::collections::VecDeque;

/// 一帧的计量样本：CPU 分段 + GPU 非重叠区间 + 规模读数，全部毫秒。
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct FrameSample {
    /// 相邻两次 `draw_frame` 起点的墙钟间隔（含 Update 调度、winit 与 `draw_frame` 全部）。
    pub frame_wall_ms: f32,
    pub wait_slot_ms: f32,
    pub acquire_ms: f32,
    /// DrawList 组装（`drawlist::assemble_update`）。
    pub assemble_ms: f32,
    /// 帧准备 `rings` 四段总计：`rings_scene_prep_ms + rings_cluster_ms + rings_prepare_gi_ms + rings_tables_ms`。
    pub rings_ms: f32,
    /// F32 场景准备子段总计（以下五子段之和，不含 cluster / 四环写入 / GI 准备）：
    /// `rings_dirty_log_ms + rings_view_light_ms + rings_ibl_ms + rings_aabb_ms + rings_shadow_ubo_ms`。
    pub rings_scene_prep_ms: f32,
    /// 场景准备子段 1：组装核验（`verify_assembly`）、`ParityDirty::take`、自发光脏槽收集与装配日志。
    pub rings_dirty_log_ms: f32,
    /// 场景准备子段 2：相机视图提取（`FrameView::from_camera`）与方向光/环境光收集（`FrameLight::gather`）。
    pub rings_view_light_ms: f32,
    /// 场景准备子段 3：IBL 烘焙计划判定（`ibl.prepare_plan`）。
    pub rings_ibl_ms: f32,
    /// 场景准备子段 4：场景世界 AABB 缓存更新（`scene_aabb_cache.get_or_update`）。
    pub rings_aabb_ms: f32,
    /// 场景准备子段 5：级联阴影拟合、缓存调度与 800B UBO 写入（`shadow.prepare_ubo`）。
    pub rings_shadow_ubo_ms: f32,
    /// 向后兼容汇总键：恒等于 `rings_scene_prep_ms`（保留既有 BRP/报表键名）。
    pub rings_shadow_ms: f32,
    /// `rings` 第二段：ECS 灯光同步与 cluster 均匀数据/光源脏行写入（不含阴影与四环）。
    pub rings_cluster_ms: f32,
    /// `rings` 第三段：求交/SSAO/SSR/GI 备料与主帧 UBO 写入（不含四实例环与可见性链）。
    pub rings_prepare_gi_ms: f32,
    /// `rings` 第四段：model / material / presence / lod 四实例环写入（不含阴影/分簇/GI）。
    pub rings_tables_ms: f32,
    /// 可见性/UI/后链备料 + 整帧录制与 `queue_submit`。
    pub record_submit_ms: f32,
    /// `queue_present` 调用本身（不等于上屏时刻）。
    pub present_ms: f32,
    /// 上述 CPU 六段合计。
    pub cpu_total_ms: f32,
    pub gpu_compute_ms: f32,
    /// ③ shadow depth pass（四级联总计）。
    pub gpu_shadow_ms: f32,
    /// ② shadow 剔除与命令组装。
    pub gpu_shadow_build_ms: f32,
    /// ③ shadow 级联 0 深度光栅化。
    pub gpu_shadow_c0_ms: f32,
    /// ③ shadow 级联 1 深度光栅化。
    pub gpu_shadow_c1_ms: f32,
    /// ③ shadow 级联 2 深度光栅化。
    pub gpu_shadow_c2_ms: f32,
    /// ③ shadow 级联 3 深度光栅化。
    pub gpu_shadow_c3_ms: f32,
    /// ④.65 屏幕阴影遮罩求值（ScreenShadow Pass）。
    pub gpu_shadow_eval_ms: f32,
    /// ④ G-buffer pass。
    pub gpu_gbuffer_ms: f32,
    /// ⑤ 延迟光照合成纯耗时（`ShadowEval → Composite`，不含 GI/SSAO/SSR/透明层）。
    pub gpu_composite_ms: f32,
    /// ⑤.2 透明前向 + HDR 转只读纯耗时（`Ssr → Lighting`）。
    pub gpu_transparent_ms: f32,
    /// 合成 + 透明层兼容汇总（`gpu_composite_ms + gpu_transparent_ms`）。
    pub gpu_lighting_ms: f32,
    /// ⑥ Hi-Z 金字塔构建。
    pub gpu_hiz_ms: f32,
    /// ④.5 表面缓存总计（`GBuffer → SurfaceCache`）；GI 关/冻结 ≈ 0。
    pub gpu_gi_ms: f32,
    /// ④.5 GI 世界侧准备。
    pub gpu_gi_world_prep_ms: f32,
    /// ④.5 GI 辐射估计 + bounce 申请。
    pub gpu_gi_estimate_ms: f32,
    /// ④.5 GI 世界侧空间/时域滤波。
    pub gpu_gi_world_filter_ms: f32,
    /// ④.5 GI 屏幕消费链（gather/去噪/上采样）。
    pub gpu_gi_screen_ms: f32,
    /// ② TLAS 更新耗时（GI 侧独立归因，与 `gpu_ray_tracing_tlas_ms` 同源）。
    pub gpu_gi_tlas_ms: f32,
    /// ④.6 屏幕空间环境光遮蔽（SSAO）。
    pub gpu_ssao_ms: f32,
    /// ⑤.1 屏幕空间反射（SSR）。
    pub gpu_ssr_ms: f32,
    /// ② IBL 烘焙（捕获 + SH + 预滤波）。
    pub gpu_ibl_capture_ms: f32,
    /// ② 光线求交 TLAS 组装/构建（含屏障）。
    pub gpu_ray_tracing_tlas_ms: f32,
    /// ② 光线求交调试图主射线。
    pub gpu_ray_tracing_rays_ms: f32,
    /// ⑦⑧ 后处理 + UI（Bloom/tonemap/SMAA/neighborhood + UI）。
    pub gpu_present_ms: f32,
    /// T0→T9 全帧。
    pub gpu_total_ms: f32,
    /// 在场行数（= GPU 命令条数）与剔除后可见数。
    pub instance_rows: u32,
    pub visible_rows: u32,
}

/// 帧样本环形账（`draw_frame` 每帧 push，满 [`Self::CAPACITY`] 挤掉最旧）。
#[derive(bevy::prelude::Resource)]
pub struct PerfLedger {
    samples: VecDeque<FrameSample>,
    /// 上一帧 `draw_frame` 起点（首帧为 `None`，间隔记 0）。
    last_frame_start: Option<std::time::Instant>,
}

impl Default for PerfLedger {
    fn default() -> Self {
        Self::new()
    }
}

/// 单字段窗口统计摘要（p50/p95/p99/mean/样本数；保留三位小数由调用方按需格式化）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MetricSummary {
    pub p50: Option<f32>,
    pub p95: Option<f32>,
    pub p99: Option<f32>,
    pub mean: f32,
    pub n: usize,
}

impl PerfLedger {
    /// 环形窗口容量（帧）。
    pub const CAPACITY: usize = 2048;

    pub fn new() -> Self {
        Self {
            samples: VecDeque::with_capacity(Self::CAPACITY),
            last_frame_start: None,
        }
    }

    /// `draw_frame` 开头调用：返回距上一帧起点的墙钟毫秒（首帧 0）并刷新起点。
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

    /// 某字段的分位数（最近秩：排序后取第 `ceil(p×n)` 个）；无样本返回 `None`。
    pub fn percentile(&self, p: f32, field: impl Fn(&FrameSample) -> f32) -> Option<f32> {
        self.percentiles(&[p], field).pop().flatten()
    }

    /// 同一字段一次排序取多个分位数。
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

    /// 复用调用方单个 `scratch` 缓冲，在已拍好的切片上一次排序同时求 `p50/p95/p99/mean/n`。
    pub fn summarize_slice(
        samples: &[FrameSample],
        scratch: &mut Vec<f32>,
        field: impl Fn(&FrameSample) -> f32,
    ) -> MetricSummary {
        scratch.clear();
        scratch.extend(samples.iter().map(field));
        let n = scratch.len();
        if n == 0 {
            return MetricSummary {
                p50: None,
                p95: None,
                p99: None,
                mean: 0.0,
                n: 0,
            };
        }
        let sum: f32 = scratch.iter().sum();
        let mean = sum / n as f32;
        scratch.sort_by(f32::total_cmp);
        let pick = |p: f32| {
            let rank = ((p * n as f32).ceil() as usize).clamp(1, n);
            Some(scratch[rank - 1])
        };
        MetricSummary {
            p50: pick(0.50),
            p95: pick(0.95),
            p99: pick(0.99),
            mean,
            n,
        }
    }

    /// 在已拍好的切片上直接求某字段均值（保留三位小数，零额外快照克隆）。
    #[must_use]
    pub fn mean_slice_rounded(samples: &[FrameSample], field: impl Fn(&FrameSample) -> f32) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum: f32 = samples.iter().map(field).sum();
        let mean = sum / samples.len() as f32;
        f64::from((mean * 1000.0).round()) / 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_ledger_evicts_oldest_at_capacity_and_computes_percentiles() {
        let mut ledger = PerfLedger::new();
        assert!(ledger.is_empty());
        assert_eq!(ledger.percentile(0.5, |s| s.cpu_total_ms), None);

        for i in 1..=10 {
            ledger.push(FrameSample {
                cpu_total_ms: i as f32,
                ..FrameSample::default()
            });
        }
        assert_eq!(ledger.len(), 10);
        assert_eq!(ledger.latest().map(|s| s.cpu_total_ms), Some(10.0));
        assert_eq!(
            ledger.percentiles(&[0.5, 0.9, 1.0], |s| s.cpu_total_ms),
            vec![Some(5.0), Some(9.0), Some(10.0)]
        );

        for i in 0..PerfLedger::CAPACITY {
            ledger.push(FrameSample {
                cpu_total_ms: (1000 + i) as f32,
                ..FrameSample::default()
            });
        }
        assert_eq!(ledger.len(), PerfLedger::CAPACITY);
        assert_eq!(ledger.snapshot()[0].cpu_total_ms, 1000.0);

        let snap = ledger.snapshot();
        let mut scratch = Vec::with_capacity(snap.len());
        let summary = PerfLedger::summarize_slice(&snap, &mut scratch, |s| s.cpu_total_ms);
        assert_eq!(summary.n, PerfLedger::CAPACITY);
        assert_eq!(summary.p50, ledger.percentile(0.50, |s| s.cpu_total_ms));
        assert_eq!(summary.p95, ledger.percentile(0.95, |s| s.cpu_total_ms));
        assert_eq!(summary.p99, ledger.percentile(0.99, |s| s.cpu_total_ms));
    }
}
