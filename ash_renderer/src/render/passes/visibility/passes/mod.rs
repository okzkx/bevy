//! 可见性链执行层：视锥剔除、Hi-Z 遮挡、LOD 选档、Indirect 组装与 Hi-Z 深度归约 pass。

pub mod cull;
pub mod diag_sampler;
pub mod hiz_frame;
pub mod hiz_reduce;
pub mod indirect;
pub mod lod;
pub mod occlusion;
pub mod scheduler;

pub use self::cull::{CullDraw, CullPass};
pub(crate) use self::cull::CULL_PIPELINE;
pub use self::hiz_frame::HizFrameDraw;
pub use self::hiz_reduce::HizReducePass;
pub(crate) use self::hiz_reduce::HIZ_DOWNSAMPLE_PIPELINE;
pub use self::indirect::{IndirectDraw, IndirectPass};
pub(crate) use self::indirect::BUILD_INDIRECT_PIPELINE;
pub use self::lod::{LodDraw, LodPass};
pub(crate) use self::lod::LOD_SELECT_PIPELINE;
pub use self::occlusion::{OcclusionDraw, OcclusionPass};
pub(crate) use self::occlusion::OCCLUSION_PIPELINE;
pub(crate) use self::scheduler::{
    prepare_visibility_passes, VisibilityOnceLogs, VisibilityPassesCtx, VisibilitySlotCache,
};
pub use self::scheduler::{
    SlotVisibilityDiag, VisibilityDiagnosticsMut, VisibilityPrepareInput, VisibilityPrepared,
};
