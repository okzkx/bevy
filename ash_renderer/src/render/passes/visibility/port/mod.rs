//! 可见性链控制面：剔除/遮挡标记回读、按 mip 缓存的 Hi-Z 遮挡探针与金字塔统计、
//! LOD 档位对照与参数校验（纯类型化结构返回，不含 `serde_json`）。

pub mod cull_port;
pub mod hiz_port;
pub mod lod_port;

pub use self::cull_port::{
    read_cull_and_occlusion_marks, sample_cull_visible_count, CullMarksSnapshot,
};
pub use self::hiz_port::{
    probe_occlusion_entries, read_hiz_census, OcclusionProbeInput, OcclusionProbeOutput,
};
pub use self::lod_port::{
    apply_lod_params, decode_lod_gap_bits, read_lod_census, LodCensusInput, LodCensusRow,
    LodCensusSnapshot,
};
pub use super::config::{aabb_screen_rect, aabb_visible, frustum_planes, lod_raw_level};
