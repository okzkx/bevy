//! 卸载当前场景后的结构化摘要（供 `unload_world_scenes` 与远程 BRP 接口回传）。

/// 一次 `unload_world` 操作的统计摘要。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnloadWorldSummary {
    /// 本次递归销毁的受管场景根实体数（空世界重复卸载为 0）。
    pub unloaded_roots: usize,
    /// 本次从流式进场管理器取消的在飞网格/贴图任务数。
    pub canceled_stream_tasks: usize,
    /// 卸载后推进到的流式加载代次号。
    pub generation: u64,
    /// 卸载后推进到的渲染侧场景复位代数。
    pub reset_epoch: u64,
}
