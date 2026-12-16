//! 阴影资源层：类型化 UBO 打包与解码、`DEVICE_LOCAL` 缓冲族、5 层深度数组、屏幕遮罩目标族与描述符集。

pub mod buffers;
pub mod depth_array;
pub mod mask_targets;
pub mod targets;
pub mod uniforms;

pub use self::buffers::{
    DOUBLE_SIDED_COMMAND_CAPACITY, MASK_COMMAND_CAPACITY, MAX_MASK_CASCADES, SHADOW_COUNTS_SIZE,
    SHADOW_COUNTS_WORDS, SHADOW_DOUBLE_SIDED_COUNT_OFFSET, SHADOW_MASK_COUNT_OFFSET,
};
pub use self::depth_array::SHADOW_ARRAY_LAYERS;
pub use self::mask_targets::SHADOW_MASK_FORMAT;
pub(crate) use self::mask_targets::SHADOW_MASK_SET_DESC;
pub use self::targets::ShadowTargets;
#[cfg(test)]
pub(crate) use self::targets::SHADOW_BINDING_UNIFORM;
pub(crate) use self::targets::SHADOW_SET_DESC;
pub use self::uniforms::{
    decode_shadow_ubo, pack_shadow_uniforms, ShadowUniformsData, SHADOW_FLAG_PCSS,
    SHADOW_FLAG_RT_BACKEND, SHADOW_FLAG_SMOOTH_BLEND, SHADOW_FLAG_TRANSPARENT, SHADOW_UBO_SIZE,
};
