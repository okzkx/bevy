//! glTF 流式后台双工作池：网格（2 线程）与贴图（2..4 线程）彼此隔离，保证轻快网格读取永不被
//! 大图 PNG 解码阻塞；底层复用 [`PriorityWorkerPool`] 统一队列、优先级与优雅退出逻辑。

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::thread;

use bevy::asset::AssetId;
use bevy::prelude::{Image, Mesh};

use ash_common::priority_worker_pool::PriorityWorkerPool;

use super::gltf_image_reader::{decode_stream_image, ImageTask};
use super::gltf_mesh_reader::{read_primitive_mesh, PrimitiveTask};

pub(super) struct MeshWorkItem {
    pub(super) generation: u64,
    pub(super) id: AssetId<Mesh>,
    pub(super) task: PrimitiveTask,
}

pub(super) struct ImageWorkItem {
    pub(super) generation: u64,
    pub(super) id: AssetId<Image>,
    pub(super) task: ImageTask,
}

pub(super) struct MeshResult {
    pub(super) generation: u64,
    pub(super) id: AssetId<Mesh>,
    pub(super) result: Result<Mesh, String>,
}

pub(super) struct ImageResult {
    pub(super) generation: u64,
    pub(super) id: AssetId<Image>,
    pub(super) result: Result<Image, String>,
}

/// 独立后台双池：每条工作线程维护独立文件句柄缓存（`HashMap<PathBuf, File>`）。
pub(super) struct StreamWorkerPools {
    mesh_pool: PriorityWorkerPool<MeshWorkItem, MeshResult>,
    image_pool: PriorityWorkerPool<ImageWorkItem, ImageResult>,
}

impl StreamWorkerPools {
    pub(super) fn spawn() -> Self {
        // 2 条网格读取线程：按偏移 seek 读取顶点/索引极快，确保网格流永不被 PNG 解码阻塞
        let mesh_pool = PriorityWorkerPool::spawn_with_state(
            "ash-gltf-mesh",
            2,
            |_| HashMap::<PathBuf, File>::new(),
            |files, item: MeshWorkItem| MeshResult {
                generation: item.generation,
                id: item.id,
                result: read_primitive_mesh(&item.task, files),
            },
        );
        // 贴图解码线程池（按核心数 2~4 条，兼顾速度与主线程/BCn 池余量）
        let img_threads = thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(2, 4))
            .unwrap_or(2);
        let image_pool = PriorityWorkerPool::spawn_with_state(
            "ash-gltf-img",
            img_threads,
            |_| HashMap::<PathBuf, File>::new(),
            |files, item: ImageWorkItem| ImageResult {
                generation: item.generation,
                id: item.id,
                result: decode_stream_image(&item.task, files),
            },
        );
        Self {
            mesh_pool,
            image_pool,
        }
    }

    pub(super) fn enqueue_mesh(&mut self, priority: u32, item: MeshWorkItem) {
        self.mesh_pool.enqueue(priority, item);
    }

    pub(super) fn enqueue_image(&mut self, priority: u32, item: ImageWorkItem) {
        self.image_pool.enqueue(priority, item);
    }

    pub(super) fn try_recv_mesh(&self) -> Option<MeshResult> {
        self.mesh_pool.try_recv()
    }

    pub(super) fn try_recv_image(&self) -> Option<ImageResult> {
        self.image_pool.try_recv()
    }

    /// 清空双池排队中与输出通道里尚未收割的旧任务，返回实际丢弃的条目总数。
    pub(super) fn clear_pending_and_ready(&self) -> usize {
        self.mesh_pool.clear_pending()
            + self.mesh_pool.clear_ready()
            + self.image_pool.clear_pending()
            + self.image_pool.clear_ready()
    }
}
