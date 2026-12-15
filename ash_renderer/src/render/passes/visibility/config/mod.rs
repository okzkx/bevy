//! 可见性链配置层：视锥剔除、Hi-Z 遮挡（含跳变闸门与统一裁决）、LOD 选档与 Indirect 统计真源。

pub mod cull;
pub mod indirect;
pub mod lod;
pub mod occlusion;

pub use self::cull::{aabb_visible, frustum_planes, CullDiagnostics, CullSettings};
pub use self::indirect::IndirectStats;
pub use self::lod::{
    lod_hysteresis_level, lod_raw_level, validate_lod_params, LodDiagnostics, LodSettings,
};
pub use self::occlusion::{
    aabb_screen_rect, OcclusionDiagnostics, OcclusionFallback, OcclusionGate, OcclusionSettings,
    OcclusionVerdict,
};
