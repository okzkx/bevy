//! 着色器目录递归监听与尾部防抖队列：合并编辑器保存时的连发事件，只放出落盘稳定的 `.wgsl` 路径。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// 尾部防抖窗口：编辑器保存/原子替换通常在几十毫秒内连发 2~4 次事件，静默 150 ms 后合并成一批。
pub(crate) const WATCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// 纯逻辑尾部防抖队列（可独立做确定性单元测试，不依赖真实文件系统事件）。
#[derive(Debug)]
pub(crate) struct DebounceQueue {
    debounce: Duration,
    pending: BTreeSet<PathBuf>,
    last_event_at: Option<Instant>,
}

impl DebounceQueue {
    #[must_use]
    pub(crate) fn new(debounce: Duration) -> Self {
        Self {
            debounce,
            pending: BTreeSet::new(),
            last_event_at: None,
        }
    }

    /// 吸收一个变更路径（非 `.wgsl` 自动忽略）。
    pub(crate) fn push(&mut self, path: PathBuf, now: Instant) {
        if path.extension().and_then(|e| e.to_str()) != Some("wgsl") {
            return;
        }
        self.pending.insert(path);
        self.last_event_at = Some(now);
    }

    /// 当最后一次事件距今已静默满 `debounce` 时，整批取出并清空队列。
    pub(crate) fn take_ready(&mut self, now: Instant) -> Vec<PathBuf> {
        let Some(last) = self.last_event_at else {
            return Vec::new();
        };
        if now.saturating_duration_since(last) < self.debounce {
            return Vec::new();
        }
        self.last_event_at = None;
        std::mem::take(&mut self.pending).into_iter().collect()
    }
}

/// 基于 `notify::RecommendedWatcher` 的外部 `shaders/` 目录监听器。
pub(crate) struct ShaderWatcher {
    _watcher: RecommendedWatcher,
    /// `mpsc::Receiver` 非 `Sync`，包一层 `Mutex` 满足 Bevy `Resource` 的 `Send + Sync` 约束。
    rx: Mutex<Receiver<PathBuf>>,
    queue: DebounceQueue,
}

impl ShaderWatcher {
    /// 递归监听 `shaders_dir`（含 `shaders/common/`）。
    pub(crate) fn new(shaders_dir: &Path) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else {
                return;
            };
            if !is_relevant_event(&event.kind) {
                return;
            }
            for path in event.paths {
                let _ = tx.send(path);
            }
        })
        .map_err(|e| format!("初始化着色器目录监听器失败: {e}"))?;
        watcher
            .watch(shaders_dir, RecursiveMode::Recursive)
            .map_err(|e| format!("监听目录 {} 失败: {e}", shaders_dir.display()))?;
        Ok(Self {
            _watcher: watcher,
            rx: Mutex::new(rx),
            queue: DebounceQueue::new(WATCH_DEBOUNCE),
        })
    }

    /// 非阻塞拉取全部新事件并按防抖窗口吐出已稳定的 `.wgsl` 路径批次（稳态零堆分配）。
    pub(crate) fn poll_ready(&mut self) -> Vec<PathBuf> {
        let now = Instant::now();
        if let Ok(rx) = self.rx.lock() {
            while let Ok(path) = rx.try_recv() {
                self.queue.push(path, now);
            }
        }
        self.queue.take_ready(now)
    }
}

/// 仅响应新建、内容/名称变更事件，忽略纯访问/属性读取噪音。
fn is_relevant_event(kind: &EventKind) -> bool {
    matches!(kind, EventKind::Create(_) | EventKind::Modify(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_batches_rapid_saves_and_ignores_non_wgsl() {
        let mut q = DebounceQueue::new(Duration::from_millis(150));
        let t0 = Instant::now();

        q.push(PathBuf::from("a.wgsl"), t0);
        q.push(PathBuf::from("ignore.png"), t0 + Duration::from_millis(10));
        // 未满 150 ms 不应吐出
        assert!(q.take_ready(t0 + Duration::from_millis(100)).is_empty());

        // 100 ms 时又来一次保存，尾部窗口重置
        q.push(PathBuf::from("b.wgsl"), t0 + Duration::from_millis(100));
        q.push(PathBuf::from("a.wgsl"), t0 + Duration::from_millis(110));
        assert!(q.take_ready(t0 + Duration::from_millis(200)).is_empty());

        // 距最后一次事件（110 ms）满 150 ms 后一次性去重排序吐出
        let ready = q.take_ready(t0 + Duration::from_millis(260));
        assert_eq!(ready, vec![PathBuf::from("a.wgsl"), PathBuf::from("b.wgsl")]);
        assert!(q.take_ready(t0 + Duration::from_millis(500)).is_empty());
    }
}
