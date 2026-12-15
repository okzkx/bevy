//! 实体属性区的贴图缩略图降采样、负缓存与 egui 纹理句柄管理。

use std::collections::HashMap;
use std::sync::Arc;

use bevy::{asset::AssetId, prelude::*};
use wgpu_types::TextureFormat;

/// 缩略图边长（降采样目标，正方形贴图即该边长；非正方形按比例缩）。
const THUMB_EDGE: u32 = 64;
/// 缩略图显示边长（points）。
const THUMB_PT: f32 = 48.0;

/// 预览缩略图：降采样后的 RGBA8 行主序字节（gamma 域原样，egui Color32 同域）。
pub(in crate::overlay) struct TextureThumb {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// 缩略图采集缓存（采集系统侧）：AssetId → 降采样产物（`Some(None)` 表示负缓存命中）。
#[derive(Resource, Default)]
pub(in crate::overlay) struct TextureThumbnails(
    pub(super) HashMap<AssetId<Image>, Option<Arc<TextureThumb>>>,
);

/// 缩略图 egui 纹理句柄缓存（UI 侧）：AssetId → 句柄。
#[derive(Resource, Default)]
pub(in crate::overlay) struct TexturePreviewHandles(
    pub(super) HashMap<AssetId<Image>, egui::TextureHandle>,
);

/// 缩略图缓存查表：区分未缓存（调 `decode`）与负缓存 `Some(None)`（直接返回，不重复解码）。
pub(super) fn resolve_cached_thumbnail(
    cache: &HashMap<AssetId<Image>, Option<Arc<TextureThumb>>>,
    id: AssetId<Image>,
    decode: impl FnOnce() -> Option<Arc<TextureThumb>>,
) -> Option<Arc<TextureThumb>> {
    match cache.get(&id) {
        Some(cached) => cached.clone(),
        None => decode(),
    }
}

/// 降采样成最长边 [`THUMB_EDGE`] 的缩略图（块内 4×4 采样取平均）。
/// 仅支持 8bit RGBA 与单层 2D；压缩/浮点/数组纹理返回 `None`（写入负缓存）。
pub(super) fn make_thumbnail(image: &Image) -> Option<TextureThumb> {
    if !matches!(
        image.texture_descriptor.format,
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb
    ) {
        return None;
    }
    let size = image.texture_descriptor.size;
    if size.depth_or_array_layers != 1 {
        return None;
    }
    let (w, h) = (size.width.max(1), size.height.max(1));
    let mip0 = image.data.as_ref()?.get(..w as usize * h as usize * 4)?;
    let longest = w.max(h) as usize;
    let out_w = ((w as usize * THUMB_EDGE as usize).div_ceil(longest)).min(THUMB_EDGE as usize);
    let out_h = ((h as usize * THUMB_EDGE as usize).div_ceil(longest)).min(THUMB_EDGE as usize);
    const SAMPLES: usize = 4;
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for (oy, row) in rgba.chunks_mut(out_w * 4).enumerate() {
        let by0 = oy * h as usize / out_h;
        let by1 = (((oy + 1) * h as usize) / out_h).clamp(by0 + 1, h as usize);
        for (ox, px) in row.chunks_mut(4).enumerate() {
            let bx0 = ox * w as usize / out_w;
            let bx1 = (((ox + 1) * w as usize) / out_w).clamp(bx0 + 1, w as usize);
            let mut acc = [0u32; 4];
            for iy in 0..SAMPLES {
                let y = (by0 + (by1 - by0) * iy / SAMPLES).min(h as usize - 1);
                for ix in 0..SAMPLES {
                    let x = (bx0 + (bx1 - bx0) * ix / SAMPLES).min(w as usize - 1);
                    let src = (y * w as usize + x) * 4;
                    for (c, a) in acc.iter_mut().enumerate() {
                        *a += u32::from(mip0[src + c]);
                    }
                }
            }
            for (o, a) in px.iter_mut().zip(acc) {
                *o = (a / (SAMPLES * SAMPLES) as u32) as u8;
            }
        }
    }
    Some(TextureThumb {
        width: out_w as u32,
        height: out_h as u32,
        rgba,
    })
}

/// 贴图预览小图：缩略图字节 → egui 纹理（句柄按 AssetId 缓存，首见才 `load_texture`）。
pub(super) fn show_thumb(
    ui: &mut egui::Ui,
    previews: &mut TexturePreviewHandles,
    id: AssetId<Image>,
    thumb: &TextureThumb,
) {
    let handle = previews.0.entry(id).or_insert_with(|| {
        ui.ctx().load_texture(
            format!("贴图预览 {id:?}"),
            egui::ColorImage::from_rgba_unmultiplied(
                [thumb.width as usize, thumb.height as usize],
                &thumb.rgba,
            ),
            egui::TextureOptions::LINEAR,
        )
    });
    ui.add(egui::Image::new((
        handle.id(),
        egui::vec2(THUMB_PT, THUMB_PT),
    )));
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bevy::asset::AssetId;
    use bevy::prelude::Image;

    use super::resolve_cached_thumbnail;

    #[test]
    fn negative_thumbnail_cache_entry_skips_redecode() {
        let id = AssetId::<Image>::default();
        let mut cache = HashMap::new();
        cache.insert(id, None);
        let mut decode_calls = 0usize;
        let hit = resolve_cached_thumbnail(&cache, id, || {
            decode_calls += 1;
            None
        });
        assert!(hit.is_none());
        assert_eq!(decode_calls, 0, "BCn 负缓存 Some(None) 必须命中，不得重复解码");
    }
}
