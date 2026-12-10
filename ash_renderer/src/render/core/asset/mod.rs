//! bevy 资产 → 渲染器规格与 staging 字节的纯转换：不碰 Vulkan、不做上传。
//!
//! - [`image_spec`]：bevy `Image` → Vulkan 图像规格与 mip 级数。
//! - [`mesh_convert`]：bevy `Mesh` → 顶点/索引 staging 字节与顶点步长。
//!
//! 与 `core/target`（输出侧附件）对称：`asset` 是输入侧，`target` 是输出侧。

pub(crate) mod image_spec;
pub(crate) mod mesh_convert;
