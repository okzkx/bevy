//! 可见性链资源层：Hi-Z 深度金字塔图像、视图、采样/归约描述符集与回读统计。

pub mod hiz_math;
pub mod hiz_pyramid;

pub use self::hiz_pyramid::{
    occluded_reverse_z, occlusion_mip_level, HizCensus, HizPyramid,
};
pub(crate) use self::hiz_pyramid::{HIZ_OCCLUSION_SET_DESC, HIZ_REDUCE_SET_DESC};
