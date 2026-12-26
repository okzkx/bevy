//! 监控历史：按独立 0.5s 节拍采一个点（fps/进程内存/系统内存/显存预算），
//! 使用 [`VecDeque`] 环形累积（O(1) 淘汰队首），供远程 `monitor_stats` / `monitor_history` /
//! `editor_snapshot` 消费。

use std::collections::VecDeque;

use bevy::prelude::*;

use crate::core::device::context::Context;

/// 一个监控采样点。
#[derive(Clone, Copy)]
pub struct MonitorSample {
    /// 起始以来秒数。
    pub elapsed: f32,
    pub fps: f32,
    pub ms: f32,
    /// 进程工作集字节（`GetProcessMemoryInfo`；API 失败为 `None`）。
    pub proc_working_set: Option<u64>,
    /// 系统物理内存 `(总量, 可用)` 字节（`GlobalMemoryStatusEx`；失败为 `None`）。
    pub sys: Option<(u64, u64)>,
    /// 设备局部堆 `(usage, budget)` 字节（`VK_EXT_memory_budget`，扩展缺席为 `None`）。
    pub vram: Option<(u64, u64)>,
}

/// 监控历史：满容量 O(1) 挤掉最旧样本；窗口统计与曲线每次从 `samples` 现算。
#[derive(Resource, Default)]
pub struct MonitorHistory {
    /// 首个采样的时刻（`elapsed` 起点；`None` = 还没采过）。
    started: Option<std::time::Instant>,
    /// 独立采样节拍累加器（不依赖任何工具窗口，每 0.5 秒自动入账一点）。
    acc_secs: f32,
    acc_frames: u32,
    /// 单调递增累计采样序号（满容淘汰队首后仍严格递增，供外置编辑器心跳检测新样本）。
    sample_seq: u64,
    samples: VecDeque<MonitorSample>,
}

impl MonitorHistory {
    /// 容量：0.5s × 7200 = 1 小时。
    const CAP: usize = 7200;
    /// 自动采样间隔（秒）：0.5s = 2Hz。
    const SAMPLE_INTERVAL_SECS: f32 = 0.5;

    /// 只读访问环形采样缓冲。
    #[must_use]
    pub fn samples(&self) -> &VecDeque<MonitorSample> {
        &self.samples
    }

    /// 累计采样总序号（单调递增，满 7200 点后仍随每次采样递增）。
    #[must_use]
    pub fn sample_seq(&self) -> u64 {
        self.sample_seq
    }

    /// 每帧推进独立监控节拍：累计满 0.5s 时自动采样并入账 `samples`。
    pub fn tick_and_sample(&mut self, delta_secs: f32, ctx: Option<&Context>) -> bool {
        self.acc_secs += delta_secs.max(0.0);
        self.acc_frames += 1;
        if self.acc_secs >= Self::SAMPLE_INTERVAL_SECS {
            let avg = self.acc_secs / self.acc_frames.max(1) as f32;
            let fps = 1.0 / avg.max(1e-6);
            let ms = avg * 1000.0;
            self.acc_secs = 0.0;
            self.acc_frames = 0;
            self.sample(fps, ms, ctx);
            true
        } else {
            false
        }
    }

    /// 采一个点：fps 快照 + 进程/系统内存 + 显存读数。
    fn sample(&mut self, fps: f32, ms: f32, ctx: Option<&Context>) {
        let elapsed = match self.started {
            Some(t) => t.elapsed().as_secs_f32(),
            None => {
                self.started = Some(std::time::Instant::now());
                0.0
            }
        };
        let vram = ctx.and_then(|ctx| ctx.memory_budget()).map(|heaps| {
            // 设备局部堆可能有多个（独立显卡 + 小显存堆）：usage/budget 求和
            heaps
                .iter()
                .filter(|h| h.device_local)
                .fold((0u64, 0u64), |(u, b), h| (u + h.usage, b + h.budget))
        });
        self.push_sample(MonitorSample {
            elapsed,
            fps,
            ms,
            proc_working_set: process_working_set(),
            sys: system_memory(),
            vram,
        });
    }

    fn push_sample(&mut self, sample: MonitorSample) {
        while self.samples.len() >= Self::CAP {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        self.sample_seq += 1;
    }
}

/// 进程工作集字节。失败静默 `None`——缺一行监控读数不值得报错。
#[cfg(windows)]
fn process_working_set() -> Option<u64> {
    use windows::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // # Safety: `counters` 为合法可写指针、`cb` 恰为结构体大小（API 契约）
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb).ok()? };
    Some(counters.WorkingSetSize as u64)
}

#[cfg(not(windows))]
fn process_working_set() -> Option<u64> {
    None
}

/// 系统物理内存（总量, 可用）字节。
#[cfg(windows)]
fn system_memory() -> Option<(u64, u64)> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // # Safety: `status` 为合法可写指针、`dwLength` 恰为结构体大小（API 契约）
    unsafe { GlobalMemoryStatusEx(&mut status).ok()? };
    Some((status.ullTotalPhys, status.ullAvailPhys))
}

#[cfg(not(windows))]
fn system_memory() -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_history_ring_evicts_oldest_in_o1() {
        let mut hist = MonitorHistory::default();
        for i in 0..(MonitorHistory::CAP + 5) {
            hist.push_sample(MonitorSample {
                elapsed: i as f32,
                fps: 60.0,
                ms: 16.6,
                proc_working_set: None,
                sys: None,
                vram: None,
            });
        }
        assert_eq!(hist.samples().len(), MonitorHistory::CAP);
        assert_eq!(hist.sample_seq(), (MonitorHistory::CAP + 5) as u64);
        assert_eq!(hist.samples().front().map(|s| s.elapsed), Some(5.0));
        assert_eq!(
            hist.samples().back().map(|s| s.elapsed),
            Some((MonitorHistory::CAP + 4) as f32)
        );
    }

    #[test]
    fn tick_and_sample_records_at_half_second_interval() {
        let mut hist = MonitorHistory::default();
        assert!(!hist.tick_and_sample(0.25, None));
        assert!(hist.samples().is_empty());
        assert_eq!(hist.sample_seq(), 0);
        assert!(hist.tick_and_sample(0.25, None));
        assert_eq!(hist.samples().len(), 1);
        assert_eq!(hist.sample_seq(), 1);
        let s = hist.samples().back().unwrap();
        assert!((s.fps - 4.0).abs() < 0.01);
        assert!((s.ms - 250.0).abs() < 0.1);
    }
}
