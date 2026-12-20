//! 后台 BCn 异步烘焙与缓存读取线程池：把磁盘 `.ashbcn` 读写与耗时的 BC1/BC3/BC4/BC5/BC7
//! 块压缩彻底迁出主线程，主线程 `flush_uploads` 每帧非阻塞收割已完成产物。
//!
//! 底层并发队列与优雅退出复用 [`crate::common::priority_worker_pool::PriorityWorkerPool`]；
//! 主线程侧按 `(AssetId<Image>, image_epoch, target_base_mip)` 去重，旧代数或已被覆盖的完成结果
//! 在收割时自动丢弃。

use std::collections::HashMap;
use std::thread;

use bevy::asset::AssetId;
use bevy::image::Image;
use bevy::log::warn;

use crate::common::priority_worker_pool::PriorityWorkerPool;

use super::bcn::{bake_with_alpha, has_alpha, tail_base_mip, BakeError, BakedBcn, TextureRole};
use super::bcn_cache::{cache_key, BcnCache};

/// 单张贴图的后台工作请求种类。
pub(in crate::driver) enum BcnJobInput {
    /// 来自主线程 `Assets<Image>` 的解码 RGBA8 像素：查缓存，未命中则全链现烤落盘再切片。
    FromRgba {
        role: TextureRole,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        /// 目标起始 mip：`Some(base)` 按给定级切片；`None` 时按 `tail_max_dim` 自动选低清尾部。
        target_base_mip: Option<u32>,
        /// `target_base_mip == None` 时用于计算尾部低清的尺寸上限（0 = 直接全高清 Mip 0）。
        tail_max_dim: u32,
    },
    /// 已知磁盘缓存键的快速升降级：`seek` 直读目标 mip 区间，不碰源像素。
    FromCache {
        role: TextureRole,
        cache_key: u64,
        target_base_mip: u32,
    },
}

/// 后台任务产出结果。
pub(in crate::driver) enum BcnWorkOutcome {
    /// 命中磁盘缓存（按需只读目标 Mip 区间）。
    CacheHit(BakedBcn),
    /// 缓存未命中，后台全链烘焙写盘后切出目标 Mip 区间。
    Baked(BakedBcn),
    /// `FromCache` 时磁盘文件意外缺失，调用方回退走源像素重提。
    CacheMiss,
}

/// 传回主线程的单条完成消息。
pub(in crate::driver) struct BcnJobResult {
    pub id: AssetId<Image>,
    pub request_gen: u64,
    pub image_epoch: u64,
    pub cache_key: u64,
    pub role: TextureRole,
    pub outcome: Result<BcnWorkOutcome, BakeError>,
}

struct BcnJobPayload {
    id: AssetId<Image>,
    request_gen: u64,
    image_epoch: u64,
    input: BcnJobInput,
}

/// 主线程侧记录的在途签名，用于同图去重与识别过期结果。
#[derive(Clone, Copy, PartialEq, Eq)]
struct InFlightKey {
    request_gen: u64,
    image_epoch: u64,
    target_base_mip: Option<u32>,
    tail_max_dim: u32,
}

/// 后台 BCn 异步工作池。
pub(in crate::driver) struct BcnWorkerPool {
    pool: PriorityWorkerPool<BcnJobPayload, BcnJobResult>,
    in_flight: HashMap<AssetId<Image>, InFlightKey>,
}

impl BcnWorkerPool {
    /// 启动默认目录的后台工作池。
    #[must_use]
    pub(in crate::driver) fn open_default() -> Self {
        Self::with_cache(BcnCache::open(), default_worker_count())
    }

    /// 按给定缓存目录与线程数启动工作池（测试与定制入口）。
    #[must_use]
    pub(in crate::driver) fn with_cache(cache: BcnCache, worker_count: usize) -> Self {
        let pool = PriorityWorkerPool::spawn_with_state(
            "ash-bcn",
            worker_count,
            move |_| cache.clone(),
            |worker_cache, job| run_job(job, worker_cache),
        );
        Self {
            pool,
            in_flight: HashMap::new(),
        }
    }

    /// 当前在途（尚未被主线程收割）的贴图任务数。
    #[must_use]
    pub(in crate::driver) fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }

    /// 提交从源像素出发的 BCn 任务；若同图同代数同目标已在途则直接跳过，不克隆像素缓冲。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::driver) fn submit_rgba(
        &mut self,
        id: AssetId<Image>,
        image_epoch: u64,
        priority: u32,
        role: TextureRole,
        width: u32,
        height: u32,
        rgba: &[u8],
        target_base_mip: Option<u32>,
        tail_max_dim: u32,
    ) -> bool {
        if let Some(existing) = self.in_flight.get(&id)
            && existing.image_epoch == image_epoch
            && existing.target_base_mip == target_base_mip
            && existing.tail_max_dim == tail_max_dim
        {
            return false;
        }
        let rgba_owned = rgba.to_vec();
        let request_gen = self.pool.enqueue_with_seq(priority, |seq| BcnJobPayload {
            id,
            request_gen: seq,
            image_epoch,
            input: BcnJobInput::FromRgba {
                role,
                width,
                height,
                rgba: rgba_owned,
                target_base_mip,
                tail_max_dim,
            },
        });
        self.in_flight.insert(
            id,
            InFlightKey {
                request_gen,
                image_epoch,
                target_base_mip,
                tail_max_dim,
            },
        );
        true
    }

    /// 提交已知缓存键的快速 Mip 升降级读取任务；同图同目标已在途则去重忽略。
    pub(in crate::driver) fn submit_cache_range(
        &mut self,
        id: AssetId<Image>,
        image_epoch: u64,
        priority: u32,
        role: TextureRole,
        cache_key: u64,
        target_base_mip: u32,
    ) -> bool {
        if let Some(existing) = self.in_flight.get(&id)
            && existing.image_epoch == image_epoch
            && existing.target_base_mip == Some(target_base_mip)
        {
            return false;
        }
        let request_gen = self.pool.enqueue_with_seq(priority, |seq| BcnJobPayload {
            id,
            request_gen: seq,
            image_epoch,
            input: BcnJobInput::FromCache {
                role,
                cache_key,
                target_base_mip,
            },
        });
        self.in_flight.insert(
            id,
            InFlightKey {
                request_gen,
                image_epoch,
                target_base_mip: Some(target_base_mip),
                tail_max_dim: 0,
            },
        );
        true
    }

    /// 取消并忘掉指定贴图的在途状态（资产卸载时调用）。
    pub(in crate::driver) fn cancel(&mut self, id: AssetId<Image>) {
        self.in_flight.remove(&id);
    }

    /// 清空全部排队与待收割的后台 BCn 任务并重置在途跟踪表（整场景卸载时调用）。
    /// 正在后台线程收尾的旧任务将在下次 [`Self::drain_ready`] 因不在 `in_flight` 表中而被丢弃。
    pub(in crate::driver) fn cancel_all(&mut self) -> usize {
        let count = self.in_flight.len();
        self.in_flight.clear();
        let _ = self.pool.clear_pending();
        let _ = self.pool.clear_ready();
        count
    }

    /// 非阻塞收割全部已完成结果，自动过滤掉已被更新请求覆盖的过期结果。
    pub(in crate::driver) fn drain_ready(&mut self) -> Vec<BcnJobResult> {
        let mut out = Vec::new();
        for res in self.pool.drain_ready() {
            let is_latest = self
                .in_flight
                .get(&res.id)
                .is_some_and(|key| key.request_gen == res.request_gen);
            if is_latest {
                self.in_flight.remove(&res.id);
                out.push(res);
            }
        }
        out
    }
}

/// 工作线程数：编码器内部已走 rayon 并行，外层 2~3 条线程刚好掩盖磁盘 I/O 与编码空隙且不过度争抢核心。
fn default_worker_count() -> usize {
    thread::available_parallelism()
        .map(|n| (n.get() / 4).clamp(2, 3))
        .unwrap_or(2)
}

fn run_job(job: BcnJobPayload, cache: &BcnCache) -> BcnJobResult {
    match job.input {
        BcnJobInput::FromCache {
            role,
            cache_key: key,
            target_base_mip,
        } => {
            let outcome = match cache.load_range(key, target_base_mip) {
                Some(baked) => Ok(BcnWorkOutcome::CacheHit(baked)),
                None => Ok(BcnWorkOutcome::CacheMiss),
            };
            BcnJobResult {
                id: job.id,
                request_gen: job.request_gen,
                image_epoch: job.image_epoch,
                cache_key: key,
                role,
                outcome,
            }
        }
        BcnJobInput::FromRgba {
            role,
            width,
            height,
            rgba,
            target_base_mip,
            tail_max_dim,
        } => {
            let key = cache_key(role, &rgba, width, height);
            // 先查缓存头确定实际 base_mip，再按需 seek 只读目标区间
            if let Some(hdr) = cache.load_header(key) {
                let desired = target_base_mip.unwrap_or_else(|| {
                    tail_base_mip(hdr.width, hdr.height, hdr.mip_levels, tail_max_dim)
                });
                if let Some(baked) = cache.load_range(key, desired) {
                    return BcnJobResult {
                        id: job.id,
                        request_gen: job.request_gen,
                        image_epoch: job.image_epoch,
                        cache_key: key,
                        role,
                        outcome: Ok(BcnWorkOutcome::CacheHit(baked)),
                    };
                }
            }
            let alpha = has_alpha(&rgba);
            let outcome = bake_with_alpha(role, &rgba, width, height, alpha).map(|full| {
                if let Err(e) = cache.store(key, &full) {
                    warn!("贴图 {:?} BCn 缓存写回失败({e}),本次现烤直用不落盘", job.id);
                }
                let desired = target_base_mip.unwrap_or_else(|| {
                    tail_base_mip(
                        full.full_width,
                        full.full_height,
                        full.full_mip_levels,
                        tail_max_dim,
                    )
                });
                let sliced = full.slice_from(desired).unwrap_or(full);
                BcnWorkOutcome::Baked(sliced)
            });
            BcnJobResult {
                id: job.id,
                request_gen: job.request_gen,
                image_epoch: job.image_epoch,
                cache_key: key,
                role,
                outcome,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn solid(width: u32, height: u32, r: u8) -> Vec<u8> {
        vec![r, 80, 120, 255]
            .into_iter()
            .cycle()
            .take((width * height * 4) as usize)
            .collect()
    }

    #[test]
    fn worker_pool_bakes_caches_and_serves_tail_and_full_ranges() {
        let dir = std::env::temp_dir().join(format!("ash_bcn_worker_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = BcnCache::open_dir(dir.clone());
        let mut pool = BcnWorkerPool::with_cache(cache, 2);

        let mut images = bevy::asset::Assets::<Image>::default();
        let h = images.add(Image::default());
        let id = h.id();

        // 首次提交：自动请求低清尾部（max_dim = 8，32×32 → base_mip = 2，8×8）
        let px = solid(32, 32, 200);
        assert!(pool.submit_rgba(id, 0, 10, TextureRole::BaseColor, 32, 32, &px, None, 8));
        // 同参数重复提交必须去重
        assert!(!pool.submit_rgba(id, 0, 10, TextureRole::BaseColor, 32, 32, &px, None, 8));

        let deadline = Instant::now() + Duration::from_secs(5);
        let first = loop {
            let got = pool.drain_ready();
            if let Some(item) = got.into_iter().next() {
                break item;
            }
            assert!(Instant::now() < deadline, "后台烘焙超时");
            thread::sleep(Duration::from_millis(5));
        };
        let key = first.cache_key;
        match first.outcome.expect("首次烘焙应成功") {
            BcnWorkOutcome::Baked(baked) => {
                assert_eq!(baked.base_mip, 2);
                assert_eq!((baked.width, baked.height), (8, 8));
                assert_eq!((baked.full_width, baked.full_height), (32, 32));
            }
            _ => panic!("冷缓存首次应走 Baked"),
        }

        // 第二次直接按缓存键升至高清 Mip 0
        assert!(pool.submit_cache_range(id, 0, 5, TextureRole::BaseColor, key, 0));
        let second = loop {
            let got = pool.drain_ready();
            if let Some(item) = got.into_iter().next() {
                break item;
            }
            assert!(Instant::now() < deadline, "缓存读取超时");
            thread::sleep(Duration::from_millis(5));
        };
        match second.outcome.expect("缓存升级应成功") {
            BcnWorkOutcome::CacheHit(baked) => {
                assert_eq!(baked.base_mip, 0);
                assert_eq!((baked.width, baked.height), (32, 32));
            }
            _ => panic!("热缓存二次应走 CacheHit"),
        }

        drop(pool);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
