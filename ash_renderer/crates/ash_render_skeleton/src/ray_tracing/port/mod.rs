//! 光线求交控制面：纯数据快照、单射线拾取与设置校验入口（不含 `serde_json` 依赖，由 `remote/` 序列化）。

pub mod commands;
pub mod dump;
pub mod pick;
pub mod stats;

pub use self::commands::{apply_ray_tracing_settings, RayTracingSetParams, RayTracingSetResult};
pub use self::dump::{read_ray_tracing_dump, RayTracingDumpParams, RayTracingDumpResult};
pub use self::pick::{gpu_ray_pick, GpuRayPickHit, GpuRayPickOutcome};
pub use self::stats::{
    read_ray_tracing_census, read_ray_tracing_stats, RayTracingCensusParams,
    RayTracingCensusSnapshot, RayTracingStatsSnapshot,
};
