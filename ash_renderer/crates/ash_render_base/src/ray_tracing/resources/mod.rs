//! 光线求交资源层：BLAS 注册表、每帧 TLAS、场景求交描述符集、懒分配调试目标、单射线拾取目标与管线。

mod as_guard;
pub mod blas_registry;
pub mod debug_targets;
pub mod pick_target;
pub mod pipelines;
pub mod scene;
pub mod scene_set;
pub mod tlas;

pub use self::blas_registry::BlasRegistry;
pub use self::debug_targets::{RayDebugTargets, RAY_TRACING_STATS_SIZE};
pub use self::pick_target::{RayPickTarget, RAY_PICK_RESULT_SIZE};
pub(crate) use self::pipelines::{
    RayTracingPipelines, RAY_DEBUG_PIPELINE, RAY_DEBUG_PUSH_SIZE, RAY_DEBUG_SET_DESC,
    RAY_PICK_PIPELINE, RAY_PICK_PUSH_SIZE, RAY_PICK_SET_DESC, RAY_SCENE_SET_DESC,
    TLAS_BUILD_PIPELINE, TLAS_BUILD_PUSH_SIZE,
};
pub use self::scene::RayScene;
pub use self::scene_set::RaySceneSet;
pub use self::tlas::{TlasBuildMode, TlasFrame};
