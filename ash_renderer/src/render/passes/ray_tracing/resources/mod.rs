//! 光线求交资源层：BLAS 注册表、每帧 TLAS、场景求交描述符集、懒分配调试目标与管线。

pub mod blas_registry;
pub mod debug_targets;
pub mod pipelines;
pub mod scene;
pub mod scene_set;
pub mod tlas;

pub use self::blas_registry::BlasRegistry;
pub use self::debug_targets::{RayDebugTargets, RAY_TRACING_STATS_SIZE};
pub(crate) use self::pipelines::{
    RayTracingPipelines, RAY_DEBUG_PIPELINE, RAY_DEBUG_PUSH_SIZE, RAY_DEBUG_SET_DESC,
    RAY_SCENE_SET_DESC, TLAS_BUILD_PIPELINE, TLAS_BUILD_PUSH_SIZE,
};
pub use self::scene::RayScene;
pub use self::scene_set::RaySceneSet;
pub use self::tlas::{TlasBuildMode, TlasFrame};
