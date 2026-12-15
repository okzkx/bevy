//! 阴影资源层：类型化 UBO 打包与解码、DEVICE_LOCAL 缓冲族、深度图目标与描述符集。

pub mod buffers;
pub mod targets;
pub mod uniforms;

pub use self::buffers::{MAX_MASK_CASCADES, SHADOW_COUNTS_SIZE, SHADOW_MASK_COUNT_OFFSET};
pub use self::targets::ShadowTargets;
#[cfg(test)]
pub(crate) use self::targets::SHADOW_BINDING_UNIFORM;
pub(crate) use self::targets::SHADOW_SET_DESC;
pub use self::uniforms::{
    decode_shadow_ubo, pack_shadow_uniforms, ShadowUniformsData, SHADOW_UBO_SIZE,
};
