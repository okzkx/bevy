//! egui pass 计时读数：overlay 的 pass 写、BRP `monitor_stats` 读（资源由 overlay 插入，
//! 没装 overlay 时不存在）。

use std::collections::VecDeque;

use bevy::prelude::*;

/// egui pass 的墙钟耗时取样。它在 Update 里跑，不在 draw_frame 的计时范围内，单独记录
/// 用来排查 FPS 下降；同时保留最近若干次真实 pass 的样本供分位读数（判定线用 p50，
/// 而不是"抓一帧恰好为 0"的瞬间值）。
#[derive(Resource, Default)]
pub struct EguiPassTiming {
    /// 最近一次 egui pass 的墙钟毫秒（两层 pass 合计；跳过帧为 0）。
    pub last_ms: f32,
    /// 最近若干次"真的跑了 pass"的耗时（不含跳过帧的 0）。
    samples: VecDeque<f32>,
}

impl EguiPassTiming {
    /// 取样容量：判定线要求 BRP 采样 ≥ 100 帧，留 128 的余量。
    pub const CAPACITY: usize = 128;

    /// 记一次 pass；`ms == 0` 视为跳过帧，只更新 `last_ms`，不污染分位样本。
    pub fn record(&mut self, ms: f32) {
        self.last_ms = ms;
        if ms <= 0.0 {
            return;
        }
        if self.samples.len() == Self::CAPACITY {
            self.samples.pop_front();
        }
        self.samples.push_back(ms);
    }

    /// 最近真实 pass 的中位数毫秒；样本为空时 `None`。
    pub fn p50(&self) -> Option<f32> {
        if self.samples.is_empty() {
            return None;
        }
        let mut sorted: Vec<f32> = self.samples.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        sorted.get(sorted.len() / 2).copied()
    }

    /// 当前样本数（读取端用来判断 p50 是否可信）。
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_does_not_enter_samples() {
        let mut t = EguiPassTiming::default();
        t.record(0.0);
        assert_eq!(t.last_ms, 0.0);
        assert_eq!(t.sample_count(), 0);
        t.record(0.12);
        assert_eq!(t.sample_count(), 1);
        assert_eq!(t.p50(), Some(0.12));
    }

    #[test]
    fn p50_uses_recent_real_passes() {
        let mut t = EguiPassTiming::default();
        for ms in [0.4, 0.1, 0.3, 0.2] {
            t.record(ms);
        }
        assert_eq!(t.p50(), Some(0.3));
        assert_eq!(t.last_ms, 0.2);
    }

    #[test]
    fn capacity_drops_oldest_sample() {
        let mut t = EguiPassTiming::default();
        for _ in 0..EguiPassTiming::CAPACITY + 4 {
            t.record(1.0);
        }
        assert_eq!(t.sample_count(), EguiPassTiming::CAPACITY);
    }
}
