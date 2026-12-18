//! 资产驻留：bevy `Mesh`/`Image` 转换（在 `core::asset`）后上传进显存，按资产身份去重，负责扩容与延迟回收。

pub mod gpu_image;
pub mod image_cache;
pub mod mesh_pool;
pub mod mesh_slot;
