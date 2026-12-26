//! 纯数据 64×64 贴图缩略图降采样、负缓存与零外部依赖 PNG/Base64 编码器。
//!
//! 下沉至 `ash_scene`（零 `egui`、零 `ash::vk`），供 BRP `ash_renderer/texture_thumbnail`
//! 按 `AssetId<Image>` 懒取轻量缩略图；对 BCn/浮点/数组纹理写入负缓存，绝不重复解码。

use std::collections::HashMap;
use std::sync::Arc;

use bevy::{asset::AssetId, prelude::*};
use wgpu_types::{TextureDimension, TextureFormat};

const THUMB_EDGE: u32 = 64;
const CACHE_LIMIT: usize = 512;

/// 降采样并编码完成的 PNG 缩略图数据。
#[derive(Clone, Debug)]
pub struct TextureThumbData {
    pub width: u32,
    pub height: u32,
    pub png_base64: String,
    pub format_label: String,
}

/// 缩略图缓存条目：区分可预览图与负缓存（无 CPU 像素 / BCn / 浮点 / 非 2D 单层）。
#[derive(Clone, Debug)]
pub enum TextureThumbOutcome {
    Available(Arc<TextureThumbData>),
    Unavailable {
        reason: &'static str,
        format_label: String,
    },
}

/// 纯数据贴图缩略图缓存资源（含负缓存与容量上限防长跑泄漏）。
#[derive(Resource, Default)]
pub struct TextureThumbnailCache {
    entries: HashMap<AssetId<Image>, TextureThumbOutcome>,
}

impl TextureThumbnailCache {
    /// 按 `AssetId<Image>` 查缓存或按需生成 64×64 PNG 缩略图。
    /// 尚未加载完成的贴图绝不写入负缓存，确保流式到货后可立即自愈命中。
    pub fn resolve(
        &mut self,
        id: AssetId<Image>,
        images: Option<&Assets<Image>>,
    ) -> TextureThumbOutcome {
        if let Some(cached) = self.entries.get(&id) {
            return cached.clone();
        }
        let Some(img) = images.and_then(|assets| assets.get(id)) else {
            return TextureThumbOutcome::Unavailable {
                reason: "CPU 侧 Image 资产不存在或尚未加载完成",
                format_label: "unknown".to_owned(),
            };
        };
        let outcome = build_thumbnail_outcome(img);
        if self.entries.len() >= CACHE_LIMIT {
            self.entries.clear();
        }
        self.entries.insert(id, outcome.clone());
        outcome
    }

    /// 贴图资产新增、修改或移除时失效对应缓存条目，避免陈旧缩略图残留。
    pub fn invalidate(&mut self, id: AssetId<Image>) {
        self.entries.remove(&id);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn build_thumbnail_outcome(image: &Image) -> TextureThumbOutcome {
    let format_label = format!("{:?}", image.texture_descriptor.format);
    if !matches!(
        image.texture_descriptor.format,
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb
    ) {
        return TextureThumbOutcome::Unavailable {
            reason: "压缩/浮点等非 RGBA8 贴图暂不支持 CPU 缩略图解码",
            format_label,
        };
    }
    let size = image.texture_descriptor.size;
    if image.texture_descriptor.dimension != TextureDimension::D2
        || size.depth_or_array_layers != 1
        || size.width == 0
        || size.height == 0
    {
        return TextureThumbOutcome::Unavailable {
            reason: "仅支持非空单层 2D 贴图缩略图",
            format_label,
        };
    }
    let (w, h) = (size.width, size.height);
    let Some(byte_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return TextureThumbOutcome::Unavailable {
            reason: "贴图尺寸计算溢出",
            format_label,
        };
    };
    let Some(mip0) = image.data.as_ref().and_then(|d| d.get(..byte_len)) else {
        return TextureThumbOutcome::Unavailable {
            reason: "CPU 原始像素已释放（例如 BCn 驻留流送贴图）",
            format_label,
        };
    };

    let (out_w, out_h, rgba) = downsample_rgba8(mip0, w, h, THUMB_EDGE);
    let png_bytes = encode_rgba_png(out_w, out_h, &rgba);
    let png_base64 = encode_base64(&png_bytes);
    TextureThumbOutcome::Available(Arc::new(TextureThumbData {
        width: out_w,
        height: out_h,
        png_base64,
        format_label,
    }))
}

fn downsample_rgba8(mip0: &[u8], w: u32, h: u32, max_edge: u32) -> (u32, u32, Vec<u8>) {
    let longest = w.max(h) as usize;
    let out_w = ((w as usize * max_edge as usize).div_ceil(longest)).clamp(1, max_edge as usize);
    let out_h = ((h as usize * max_edge as usize).div_ceil(longest)).clamp(1, max_edge as usize);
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
    (out_w as u32, out_h as u32, rgba)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// 零外部依赖标准 RGBA8 PNG 编码器（64×64 缩略图走无损 zlib stored block，仅 ~16 KB）。
fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_bytes = width as usize * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for row in rgba.chunks_exact(row_bytes) {
        raw.push(0u8); // filter type 0 = None
        raw.extend_from_slice(row);
    }

    // zlib 容器（CMF=0x78, FLG=0x01）+ 若干 <= 65535 字节的无压缩 stored 块 + Adler32
    let mut zlib = Vec::with_capacity(raw.len() + 32);
    zlib.push(0x78);
    zlib.push(0x01);
    let chunks: Vec<&[u8]> = if raw.is_empty() {
        vec![&[]]
    } else {
        raw.chunks(65535).collect()
    };
    for (idx, block) in chunks.iter().enumerate() {
        let is_final = u8::from(idx + 1 == chunks.len());
        let len = block.len() as u16;
        zlib.push(is_final);
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type = RGBA
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &zlib);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu_types::{Extent3d, TextureDimension};

    #[test]
    fn downsamples_rgba8_to_valid_png_and_caches_negative_bcn() {
        let img = Image::new_fill(
            Extent3d {
                width: 128,
                height: 64,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[255, 128, 64, 255],
            TextureFormat::Rgba8UnormSrgb,
            default(),
        );
        let mut assets = Assets::<Image>::default();
        let h_ok = assets.add(img);

        let mut bcn = Image::new_fill(
            Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0; 16],
            TextureFormat::Bc7RgbaUnormSrgb,
            default(),
        );
        bcn.data = None;
        let h_bcn = assets.add(bcn);

        let mut cache = TextureThumbnailCache::default();
        let res_ok = cache.resolve(h_ok.id(), Some(&assets));
        match res_ok {
            TextureThumbOutcome::Available(data) => {
                assert_eq!(data.width, 64);
                assert_eq!(data.height, 32);
                assert!(data.png_base64.starts_with("iVBORw0KGgo")); // PNG 魔数 Base64
            }
            TextureThumbOutcome::Unavailable { reason, .. } => panic!("预期成功，实际失败: {reason}"),
        }

        let res_bcn = cache.resolve(h_bcn.id(), Some(&assets));
        assert!(matches!(res_bcn, TextureThumbOutcome::Unavailable { .. }));
        assert_eq!(cache.len(), 2);
        // 再次查负缓存无需资产容器也能直接命中
        let res_bcn2 = cache.resolve(h_bcn.id(), None);
        assert!(matches!(res_bcn2, TextureThumbOutcome::Unavailable { .. }));
    }

    #[test]
    fn missing_image_is_not_negative_cached_and_invalidate_refreshes_entry() {
        let mut assets = Assets::<Image>::default();
        let reserved = assets.reserve_handle();
        let mut cache = TextureThumbnailCache::default();

        // 尚未到货时不写负缓存，避免流式加载到齐后永久卡死在 Unavailable
        let pending = cache.resolve(reserved.id(), Some(&assets));
        assert!(matches!(pending, TextureThumbOutcome::Unavailable { .. }));
        assert!(cache.is_empty());

        // 贴图到货后立即自愈并成功生成缩略图
        let img = Image::new_fill(
            Extent3d {
                width: 16,
                height: 16,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[32, 64, 128, 255],
            TextureFormat::Rgba8UnormSrgb,
            default(),
        );
        let _ = assets.insert(reserved.id(), img);
        assert!(matches!(
            cache.resolve(reserved.id(), Some(&assets)),
            TextureThumbOutcome::Available(_)
        ));
        assert_eq!(cache.len(), 1);

        // 收到资产变更时按 ID 失效对应条目
        cache.invalidate(reserved.id());
        assert!(cache.is_empty());
    }
}
