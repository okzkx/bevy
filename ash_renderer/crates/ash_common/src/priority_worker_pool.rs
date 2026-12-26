//! 通用最小堆优先级后台工作线程池（[`PriorityWorkerPool`]）：
//! 零业务依赖，支持按 `priority` 从小到大、同优先级按入队序号 FIFO 调度，支持每线程独立
//! 本地状态（如文件句柄缓存或磁盘缓存句柄），`Drop` 时自动置停、清队、唤醒并 `join` 全部线程。

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use bevy::log::{error, warn};

/// 优先级队列条目：数值越小越先出队，同优先级按 `seq` FIFO。
struct PriorityJob<J> {
    priority: u32,
    seq: u64,
    payload: J,
}

impl<J> PartialEq for PriorityJob<J> {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}

impl<J> Eq for PriorityJob<J> {}

impl<J> PartialOrd for PriorityJob<J> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<J> Ord for PriorityJob<J> {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap 是最大堆，反向比较使最小 priority / 最小 seq 先弹出。
        other
            .priority
            .cmp(&self.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct SharedQueue<J> {
    jobs: BinaryHeap<PriorityJob<J>>,
    shutdown: bool,
    live_workers: usize,
}

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 最小堆优先级后台工作线程池（`Send + Sync`，可直接内嵌于 Bevy `Resource`）。
pub struct PriorityWorkerPool<J: Send + 'static, O: Send + 'static> {
    shared: Arc<(Mutex<SharedQueue<J>>, Condvar)>,
    rx: Mutex<mpsc::Receiver<O>>,
    workers: Vec<JoinHandle<()>>,
    next_seq: u64,
    dead_warned: bool,
}

struct WorkerExitGuard<J> {
    shared: Arc<(Mutex<SharedQueue<J>>, Condvar)>,
    thread_name: String,
}

impl<J> Drop for WorkerExitGuard<J> {
    fn drop(&mut self) {
        if thread::panicking() {
            error!("后台工作线程 {} 发生异常并提前退出", self.thread_name);
        }
        let (lock, cvar) = &*self.shared;
        let mut guard = lock_recover(lock);
        guard.live_workers = guard.live_workers.saturating_sub(1);
        if guard.live_workers == 0 {
            guard.shutdown = true;
            guard.jobs.clear();
            cvar.notify_all();
        }
    }
}

impl<J: Send + 'static, O: Send + 'static> PriorityWorkerPool<J, O> {
    /// 启动包含 `worker_count` 条工作线程的优先级池，每条线程由 `init_state` 独立构造本地状态，
    /// 消费任务时调用 `work(&mut state, job) -> out`。
    #[must_use]
    pub fn spawn_with_state<S, Init, F>(
        name_prefix: &str,
        worker_count: usize,
        init_state: Init,
        work: F,
    ) -> Self
    where
        S: 'static,
        Init: Fn(usize) -> S + Send + Sync + 'static,
        F: Fn(&mut S, J) -> O + Send + Sync + 'static,
    {
        let count = worker_count.max(1);
        let shared = Arc::new((
            Mutex::new(SharedQueue {
                jobs: BinaryHeap::new(),
                shutdown: false,
                live_workers: 0,
            }),
            Condvar::new(),
        ));
        let (tx, rx) = mpsc::channel();
        let init_state = Arc::new(init_state);
        let work = Arc::new(work);
        let mut workers = Vec::with_capacity(count);

        for idx in 0..count {
            let shared_ref = Arc::clone(&shared);
            let tx_clone = tx.clone();
            let init_ref = Arc::clone(&init_state);
            let work_ref = Arc::clone(&work);
            let thread_name = format!("{name_prefix}-{idx}");
            {
                let (lock, _) = &*shared;
                lock_recover(lock).live_workers += 1;
            }
            match thread::Builder::new().name(thread_name.clone()).spawn(move || {
                let _exit_guard = WorkerExitGuard {
                    shared: Arc::clone(&shared_ref),
                    thread_name,
                };
                let mut state = init_ref(idx);
                worker_loop(&shared_ref, &tx_clone, &mut state, &*work_ref);
            }) {
                Ok(handle) => workers.push(handle),
                Err(e) => {
                    let (lock, _) = &*shared;
                    let mut guard = lock_recover(lock);
                    guard.live_workers = guard.live_workers.saturating_sub(1);
                    warn!("后台工作线程 {name_prefix}-{idx} 启动失败({e})");
                }
            }
        }

        if workers.is_empty() {
            let (lock, _) = &*shared;
            let mut guard = lock_recover(lock);
            guard.shutdown = true;
            guard.jobs.clear();
            error!("后台工作池 {name_prefix} 全部线程启动失败，已停用入队");
        }

        Self {
            shared,
            rx: Mutex::new(rx),
            workers,
            next_seq: 1,
            dead_warned: false,
        }
    }

    /// 当前仍存活的工作线程数量。
    #[must_use]
    pub fn live_worker_count(&self) -> usize {
        let (lock, _) = &*self.shared;
        lock_recover(lock).live_workers
    }

    /// 按优先级入队一个任务，返回单调递增入队序号（`seq` 从 1 起）。
    pub fn enqueue(&mut self, priority: u32, payload: J) -> u64 {
        self.enqueue_with_seq(priority, |_| payload)
    }

    /// 分配单调序号 `seq` 并用其构造任务载荷后入队（便于调用方将 `seq` 用作请求代号）。
    /// 若全部工作线程均已退出或池已关闭，则拒绝入队以防无界内存积压。
    pub fn enqueue_with_seq(&mut self, priority: u32, build: impl FnOnce(u64) -> J) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        let (lock, cvar) = &*self.shared;
        let mut guard = lock_recover(lock);
        if guard.shutdown || guard.live_workers == 0 {
            if !self.dead_warned {
                self.dead_warned = true;
                warn!("后台工作池已无存活线程或已关闭，拒绝后续任务入队以防内存积压");
            }
            return seq;
        }
        let payload = build(seq);
        guard.jobs.push(PriorityJob {
            priority,
            seq,
            payload,
        });
        cvar.notify_one();
        seq
    }

    /// 非阻塞弹出单条已完成结果（适合主线程按每帧时间/条数预算分批收割）。
    #[must_use]
    pub fn try_recv(&self) -> Option<O> {
        lock_recover(&self.rx).try_recv().ok()
    }

    /// 非阻塞收割当前通道内全部已完成结果。
    #[must_use]
    pub fn drain_ready(&self) -> Vec<O> {
        let mut out = Vec::new();
        let rx = lock_recover(&self.rx);
        while let Ok(item) = rx.try_recv() {
            out.push(item);
        }
        out
    }

    /// 清空尚未出队的排队任务，返回被丢弃的排队条数；已在工作线程中执行的任务由调用方按代次拦截。
    pub fn clear_pending(&self) -> usize {
        let (lock, _) = &*self.shared;
        let mut guard = lock_recover(lock);
        let dropped = guard.jobs.len();
        guard.jobs.clear();
        dropped
    }

    /// 丢弃输出通道中尚未收割的积压结果，返回被丢弃条数。
    pub fn clear_ready(&self) -> usize {
        let mut dropped = 0usize;
        let rx = lock_recover(&self.rx);
        while rx.try_recv().is_ok() {
            dropped += 1;
        }
        dropped
    }
}

impl<J: Send + 'static, O: Send + 'static> Drop for PriorityWorkerPool<J, O> {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        {
            // 坑：即使队列锁曾中毒也必须置 shutdown 并 notify_all，否则空闲工作线程永远阻塞在 cvar.wait 导致 join 死锁。
            let mut guard = lock_recover(lock);
            guard.shutdown = true;
            guard.jobs.clear();
            cvar.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop<J, O, S, F>(
    shared: &(Mutex<SharedQueue<J>>, Condvar),
    tx: &mpsc::Sender<O>,
    state: &mut S,
    work: &F,
) where
    F: Fn(&mut S, J) -> O,
{
    let (lock, cvar) = shared;
    loop {
        let payload = {
            let mut guard = lock_recover(lock);
            loop {
                if guard.shutdown {
                    return;
                }
                if let Some(job) = guard.jobs.pop() {
                    break job.payload;
                }
                guard = cvar.wait(guard).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let out = work(state, payload);
        if tx.send(out).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::time::{Duration, Instant};

    #[test]
    fn min_heap_orders_by_priority_then_fifo_seq() {
        let mut heap = BinaryHeap::new();
        heap.push(PriorityJob { priority: 20, seq: 1, payload: "p20_1" });
        heap.push(PriorityJob { priority: 5, seq: 2, payload: "p5_2" });
        heap.push(PriorityJob { priority: 5, seq: 3, payload: "p5_3" });
        heap.push(PriorityJob { priority: 1, seq: 4, payload: "p1_4" });

        let order: Vec<&str> = std::iter::from_fn(|| heap.pop().map(|j| j.payload)).collect();
        assert_eq!(order, vec!["p1_4", "p5_2", "p5_3", "p20_1"]);
    }

    #[test]
    fn worker_pool_executes_with_per_thread_state_and_drops_cleanly() {
        let gate = Arc::new(Barrier::new(2));
        let gate_worker = Arc::clone(&gate);
        let mut pool = PriorityWorkerPool::spawn_with_state(
            "test-prio",
            1,
            |_| 0u32,
            move |calls, (tag, block): (&'static str, bool)| {
                if block {
                    gate_worker.wait();
                }
                *calls += 1;
                (tag, *calls)
            },
        );

        // 先用栅栏占住单线程，再一次性入队乱序优先级任务，放行后应按优先级顺序产出
        pool.enqueue(0, ("blocker", true));
        thread::sleep(Duration::from_millis(20));
        pool.enqueue(30, ("low", false));
        pool.enqueue(5, ("high_a", false));
        pool.enqueue(5, ("high_b", false));
        pool.enqueue(1, ("urgent", false));
        gate.wait();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while got.len() < 5 {
            assert!(Instant::now() < deadline, "工作池返回超时");
            got.extend(pool.drain_ready());
            thread::sleep(Duration::from_millis(5));
        }

        let tags: Vec<&str> = got.iter().map(|(t, _)| *t).collect();
        let counts: Vec<u32> = got.iter().map(|(_, c)| *c).collect();
        assert_eq!(tags, vec!["blocker", "urgent", "high_a", "high_b", "low"]);
        assert_eq!(counts, vec![1, 2, 3, 4, 5]);
        drop(pool);
    }

    #[test]
    fn clear_pending_and_ready_drop_queued_work_without_stopping_workers() {
        let gate = Arc::new(Barrier::new(2));
        let gate_worker = Arc::clone(&gate);
        let mut pool = PriorityWorkerPool::spawn_with_state(
            "test-clear",
            1,
            |_| (),
            move |_, (generation, block): (u64, bool)| {
                if block {
                    gate_worker.wait();
                }
                generation
            },
        );

        pool.enqueue(0, (1, true));
        thread::sleep(Duration::from_millis(20));
        pool.enqueue(1, (1, false));
        pool.enqueue(2, (1, false));
        pool.enqueue(3, (1, false));

        // 阻塞任务在飞时，其余 3 个排队任务应被立即清空
        assert_eq!(pool.clear_pending(), 3);
        gate.wait();

        // 等阻塞中的旧任务回包到达通道，再用 clear_ready 一次性丢弃
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if pool.clear_ready() > 0 {
                break;
            }
            assert!(Instant::now() < deadline, "等待在飞旧任务回包超时");
            thread::sleep(Duration::from_millis(5));
        }

        // 清空后线程池仍存活，可继续正常执行新代次任务
        pool.enqueue(0, (2, false));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = None;
        while got.is_none() {
            assert!(Instant::now() < deadline, "清队后新代次任务未执行");
            got = pool.try_recv();
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got, Some(2));
    }

    #[test]
    fn pool_refuses_enqueue_after_all_workers_panic_and_drops_without_deadlock() {
        let mut pool = PriorityWorkerPool::spawn_with_state(
            "test-panic",
            1,
            |_| (),
            |_, should_panic: bool| {
                if should_panic {
                    panic!("simulated worker panic");
                }
                1u32
            },
        );
        pool.enqueue(0, true);
        let deadline = Instant::now() + Duration::from_secs(5);
        while pool.live_worker_count() > 0 {
            assert!(Instant::now() < deadline, "等待异常工作线程退出超时");
            thread::sleep(Duration::from_millis(5));
        }
        // 工作线程全部退出后，后续入队必须拒绝并零积压
        let mut built = false;
        pool.enqueue_with_seq(0, |_| {
            built = true;
            false
        });
        assert!(!built, "零存活线程时不应构造或积压新任务");
        assert_eq!(pool.clear_pending(), 0);
        drop(pool);
    }

    #[test]
    fn drop_does_not_deadlock_when_queue_mutex_is_poisoned() {
        let pool = PriorityWorkerPool::spawn_with_state("test-poison", 2, |_| (), |_, x: u32| x);
        let shared = Arc::clone(&pool.shared);
        let _ = thread::spawn(move || {
            let _guard = shared.0.lock().unwrap();
            panic!("poison queue mutex");
        })
        .join();
        // 即使队列锁已中毒，Drop 仍应正常唤醒工作线程并迅速返回，不死锁
        drop(pool);
    }
}
