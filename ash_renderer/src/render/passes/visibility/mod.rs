//! GPU 驱动的可见性链：每帧在 GPU 上决定画哪些物体、用哪档 LOD，并生成间接绘制命令。

pub(crate) mod cull;
pub(crate) mod hiz;
pub(crate) mod hiz_frame;
pub(crate) mod indirect;
pub(crate) mod lod;
pub(crate) mod occlusion;
pub(crate) mod visibility_gpu;
pub(crate) mod visibility_port;

pub use visibility_gpu::{VisibilityGpu, VisibilityStage};
pub use visibility_port::{
    apply_lod_params, decode_lod_gap_bits, probe_occlusion_entries, read_cull_and_occlusion_marks,
    read_hiz_census, read_lod_census, CullMarksSnapshot, LodCensusInput, LodCensusRow,
    LodCensusSnapshot, OcclusionProbeInput, OcclusionProbeOutput,
};
