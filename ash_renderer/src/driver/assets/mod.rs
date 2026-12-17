//! 资产上传的业务侧：BCn 烘焙、带 Mip 偏移表的磁盘缓存与后台异步工作池，服务 `upload` 的贴图腿。
//!
//! 只有 `driver/upload` 消费；`render` 侧不感知压缩编码（`texpresso` / `texture-compressor`
//! 只在这里被引用）。纯转换（`ImageSpec` / `ConvertedMesh`）在 `render::core::asset`。

pub(in crate::driver) mod bcn;
pub(in crate::driver) mod bcn_cache;
pub(in crate::driver) mod bcn_worker;

#[allow(unused_imports)]
pub(in crate::driver) use bcn::{
    bake_with_alpha, has_alpha, mip_extent, tail_base_mip, BakeError, BakedBcn, TextureRole,
};
#[allow(unused_imports)]
pub(in crate::driver) use bcn_cache::{cache_key, source_key, BcnCache, BcnCacheHeader};
pub(in crate::driver) use bcn_worker::{BcnWorkOutcome, BcnWorkerPool};
