//! 资产上传的业务侧：BCn 烘焙与磁盘缓存，服务 `upload` 的贴图腿。
//!
//! 只有 `driver/upload` 消费；`render` 侧不感知压缩编码（`texpresso` / `texture-compressor`
//! 只在这里被引用）。纯转换（`ImageSpec` / `ConvertedMesh`）在 `render::core::asset`。

pub(in crate::driver) mod bcn;
pub(in crate::driver) mod bcn_cache;

pub(in crate::driver) use bcn::{bake_with_alpha, has_alpha, BakeError, BakedBcn, TextureRole};
pub(in crate::driver) use bcn_cache::{cache_key, BcnCache};
