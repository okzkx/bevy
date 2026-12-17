//! 贴图渐进式 Mipmap 流送与主线程分帧上传的只读统计（每帧由上传链刷新，供面板与 BRP 观测）。

use bevy::prelude::Resource;

/// Mipmap 流送与分帧上传实时统计。
#[derive(Resource, Default, Clone, Debug)]
pub struct MipStreamingStats {
    /// 已纳入 BCn 流送追踪的贴图总数。
    pub tracked_images: usize,
    /// 当前以低清尾部（`base_mip > 0`）驻留的贴图张数（含初进场低清与超预算降级）。
    pub tail_only_images: usize,
    /// 当前以全高清（`base_mip == 0`）驻留的贴图张数。
    pub full_res_images: usize,
    /// 当前因显存预算被锁在低清层级的贴图张数。
    pub downgraded_images: usize,
    /// 后台 BCn 线程池当前在途任务数。
    pub in_flight_bcn_jobs: usize,
    /// 当前低清驻留贴图合计设备显存（字节）。
    pub tail_bytes: u64,
    /// 当前全高清驻留贴图合计设备显存（字节）。
    pub full_bytes: u64,
    /// 累计从低清无缝升至高清的换槽次数。
    pub upgrades_total: u64,
    /// 累计从高清降级到低清的换槽次数（省显存、不退白图）。
    pub downgrades_total: u64,
    /// 累计因触发每帧上传预算而把剩余资产顺延到下一帧的帧数。
    pub deferred_frames_total: u64,
    /// 最近一帧上传链实际提交的网格数。
    pub last_frame_meshes: usize,
    /// 最近一帧上传链实际提交的贴图数（含升降级换槽）。
    pub last_frame_images: usize,
    /// 最近一帧上传链实际提交的 staging 字节数。
    pub last_frame_bytes: u64,
    /// 最近一帧上传准备消耗的 CPU 毫秒数。
    pub last_frame_ms: f32,
}
