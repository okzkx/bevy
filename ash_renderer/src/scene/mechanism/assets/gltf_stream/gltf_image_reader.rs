//! 按偏移随机读取 `.glb` 内嵌图或外链 `.gltf` 贴图文件并在后台线程解码为 `bevy::image::Image`。
//! 统一保障输出为 `Rgba8Unorm` / `Rgba8UnormSrgb`，与渲染器 `image_spec` 和后台 BCn 烘焙无缝衔接。

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;

use bevy::{
    asset::RenderAssetUsages,
    image::{
        CompressedImageFormats, Image, ImageSampler, ImageSamplerDescriptor, ImageType,
    },
};
use wgpu_types::TextureFormat;

use super::gltf_mesh_reader::read_file_range;

/// 贴图字节来源：外链文件或 `.glb` Chunk 1 内的精确区间。
#[derive(Clone, Debug)]
pub(super) enum ImageDataSource {
    ExternalFile(PathBuf),
    BufferSlice {
        path: PathBuf,
        file_offset: u64,
        byte_len: usize,
        mime_type: String,
    },
}

/// 单张贴图的后台解码任务。
#[derive(Clone, Debug)]
pub(super) struct ImageTask {
    pub source: ImageDataSource,
    pub is_srgb: bool,
    pub sampler: ImageSamplerDescriptor,
}

/// 在后台线程上读取压缩图字节并解码为 `bevy::image::Image`（保证 RGBA8 格式）。
pub(super) fn decode_stream_image(
    task: &ImageTask,
    files: &mut HashMap<PathBuf, File>,
) -> Result<Image, String> {
    let (bytes, img_type) = match &task.source {
        ImageDataSource::ExternalFile(path) => {
            let bytes = std::fs::read(path)
                .map_err(|e| format!("读取贴图 {} 失败: {e}", path.display()))?;
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png")
                .to_string();
            (bytes, OwnedImageType::Extension(ext))
        }
        ImageDataSource::BufferSlice {
            path,
            file_offset,
            byte_len,
            mime_type,
        } => {
            let bytes = read_file_range(path, *file_offset, *byte_len, files)?;
            (bytes, OwnedImageType::Mime(mime_type.clone()))
        }
    };

    let image_type = match &img_type {
        OwnedImageType::Extension(ext) => ImageType::Extension(ext.as_str()),
        OwnedImageType::Mime(mime) => ImageType::MimeType(mime.as_str()),
    };

    let mut image = Image::from_buffer(
        &bytes,
        image_type,
        CompressedImageFormats::NONE,
        task.is_srgb,
        ImageSampler::Descriptor(task.sampler.clone()),
        RenderAssetUsages::default(),
    )
    .map_err(|e| format!("解码贴图失败: {e}"))?;

    // 确保输出是 `image_spec` 支持的 RGBA8（兼容灰度/16位 PNG 等源图）
    let target_fmt = if task.is_srgb {
        TextureFormat::Rgba8UnormSrgb
    } else {
        TextureFormat::Rgba8Unorm
    };
    if image.texture_descriptor.format != target_fmt
        && let Some(converted) = image.convert(target_fmt)
    {
        image = converted;
    }
    Ok(image)
}

enum OwnedImageType {
    Extension(String),
    Mime(String),
}
