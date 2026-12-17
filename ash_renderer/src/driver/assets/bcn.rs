//! BCn 显存压缩的烘焙底座：贴图数据角色 → BCn 格式选型、RGBA8 的 CPU mip 链生成、
//! 逐级块编码。纯 CPU 无 Vulkan 对象，产物 [`BakedBcn`] 交缓存层与上传直通。
//!
//! 编码分两路：BC1~BC5 用 texpresso（libsquish 血统，RangeFit 快摄合档，rayon
//! 并行）；metallicRoughness 要同时保住 G/B 两个数据通道，走纯 Rust 的 BC7 编码器
//! （texture-compressor，无 ISPC 工具链依赖）。通道约定源码核实：BC4 编 R 单通道
//! （= glTF occlusion 读 R），BC5 编 R/G 双通道（= glTF 法线 XY），BC7 是全通道
//! 压缩，正对 metallicRoughness 的 G（roughness）/B（metallic）。
//!
//! 坑：Vulkan 压缩格式要求 level-0 宽高是 4 的倍数，源图非 4 倍数时先边缘扩展再进
//! mip 链；各级压缩字节天然是块字节数的倍数，连排后 offset 无需额外对齐。
//! 块字节数与逐级字节数的正本在 `transfer::types`（上传录制端同一套算术）。

use ash::vk;
use bevy::log::debug;
use texpresso;
use thiserror::Error;

use crate::render::image_abi::full_mip_chain;
use crate::render::transfer_abi::level_bytes;

/// 缓存键与缓存文件格式都挂这个版本号：编码行为或文件布局变了，旧缓存自然失效。
pub(in crate::driver) const BAKE_VERSION: u32 = 3;

/// 贴图数据角色。枚举顺序即优先级：同一张图被多个角色引用时取最小者（数据角色
/// 优先于颜色角色——数据图用颜色格式会糊，颜色图用数据格式会丢通道）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::driver) enum TextureRole {
    /// glTF normalTexture：切线空间法线 XY（Z 采样后重建）。
    Normal,
    /// glTF metallicRoughnessTexture（roughness 在 G、metallic 在 B）。
    MetallicRoughness,
    /// glTF occlusionTexture（读 R）。
    Occlusion,
    /// glTF baseColorTexture。
    BaseColor,
    /// glTF emissiveTexture。
    Emissive,
}

/// 封闭 BCn 编码器后端（由 [`TextureRole::target_spec`] 编译期配对，消除生产 `unreachable!`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BcnEncoder {
    Bc1,
    Bc3,
    Bc4,
    Bc5,
    Bc7,
}

impl BcnEncoder {
    /// 对应的 `texpresso` 压缩配置（`Bc7` 返回 `None`，走 `texture-compressor`）。
    fn texpresso_route(self) -> Option<(texpresso::Format, texpresso::Params)> {
        let format = match self {
            Self::Bc1 => texpresso::Format::Bc1,
            Self::Bc3 => texpresso::Format::Bc3,
            Self::Bc4 => texpresso::Format::Bc4,
            Self::Bc5 => texpresso::Format::Bc5,
            Self::Bc7 => return None,
        };
        // RangeFit 快摄合：运行时烘焙的时长/质量取舍（1024² 单张 ~16ms）
        Some((
            format,
            texpresso::Params {
                algorithm: texpresso::Algorithm::RangeFit,
                ..texpresso::Params::default()
            },
        ))
    }
}

impl TextureRole {
    /// 角色 → `(vk::Format, BcnEncoder)`（sRGB 语义随角色定：颜色类 sRGB、数据类线性）。
    #[must_use]
    fn target_spec(self, has_alpha: bool) -> Option<(vk::Format, BcnEncoder)> {
        match self {
            Self::Normal => Some((vk::Format::BC5_UNORM_BLOCK, BcnEncoder::Bc5)),
            Self::Occlusion => Some((vk::Format::BC4_UNORM_BLOCK, BcnEncoder::Bc4)),
            // roughness/metallic 是线性数据，必须 UNORM 而非 SRGB 变体
            Self::MetallicRoughness => Some((vk::Format::BC7_UNORM_BLOCK, BcnEncoder::Bc7)),
            Self::BaseColor | Self::Emissive => Some(if has_alpha {
                (vk::Format::BC3_SRGB_BLOCK, BcnEncoder::Bc3)
            } else {
                (vk::Format::BC1_RGB_SRGB_BLOCK, BcnEncoder::Bc1)
            }),
        }
    }
}

/// 烘焙拒绝：不影响帧循环，调用方 warn 后按 RGBA8 现行路径兜底。
#[derive(Debug, Error)]
pub(in crate::driver) enum BakeError {
    #[error("角色 {0:?} 不压缩，不应进烘焙")]
    NotCompressible(TextureRole),
    #[error("贴图维度非法（不得为 0）：{width}×{height}")]
    ZeroDimensions { width: u32, height: u32 },
    #[error("贴图像素数据不足：需要 {need}B，实际 {got}B")]
    NotEnoughPixels { need: usize, got: usize },
    #[error("BC7 编码失败：{0}")]
    Bc7(String),
}

/// 一次烘焙或按需截断的产物：从 `base_mip` 到末级的块数据连排，offset 按 [`level_bytes`] 累计即得。
#[derive(Debug, Clone)]
pub(in crate::driver) struct BakedBcn {
    pub format: vk::Format,
    /// 本切片对应的起始 mip 级（0 = 全高清，>0 = 尾部低清子链）。
    pub base_mip: u32,
    /// 原始完整 level-0 宽高（已补到 4 的倍数）。
    pub full_width: u32,
    pub full_height: u32,
    /// 原始完整 mip 链总级数。
    pub full_mip_levels: u32,
    /// 本切片顶级（即 `base_mip`）宽高，建 VkImage 按这对。
    pub width: u32,
    pub height: u32,
    /// 本切片包含的 mip 级数（`= full_mip_levels - base_mip`）。
    pub mip_levels: u32,
    pub data: Vec<u8>,
}

/// 某级 mip 的像素尺寸（最小夹到 1，末级合法）。
#[must_use]
pub(in crate::driver) fn mip_extent(full_width: u32, full_height: u32, level: u32) -> (u32, u32) {
    ((full_width >> level).max(1), (full_height >> level).max(1))
}

/// 计算低清尾部常驻的起始 mip 级：找最精细且长宽均不超过 `max_dim` 的层级。
/// 非 2 的幂尺寸若某级仍 ≥ 4 却不是 4 的倍数，继续向更粗级退一步以避开驱动块对齐差异；
/// 原图本就不超过 `max_dim` 时返回 0（无需拆分）。
#[must_use]
pub(in crate::driver) fn tail_base_mip(
    full_width: u32,
    full_height: u32,
    full_mip_levels: u32,
    max_dim: u32,
) -> u32 {
    if full_mip_levels <= 1 || max_dim == 0 || full_width.max(full_height) <= max_dim {
        return 0;
    }
    let last = full_mip_levels - 1;
    let mut candidate = last;
    for level in 0..full_mip_levels {
        let (w, h) = mip_extent(full_width, full_height, level);
        if w <= max_dim && h <= max_dim {
            candidate = level;
            break;
        }
    }
    for level in candidate..full_mip_levels {
        let (w, h) = mip_extent(full_width, full_height, level);
        let aligned = (w < 4 || w.is_multiple_of(4)) && (h < 4 || h.is_multiple_of(4));
        if aligned {
            return level;
        }
    }
    last
}

impl BakedBcn {
    /// 某级 mip（相对本切片，0 = 本切片顶级）的压缩字节数。
    ///
    /// 宽/高按 `max(1)` 夹住：减半链在同一维降到 1 后不再降，末级仍写一个块。
    /// 不夹会让非方形贴图的末级算成 0 字节，与 bake 实际写入不符（staging 少分配
    /// 一级、磁盘缓存长度校验永不命中、每次加载重烤）。
    #[must_use]
    pub(in crate::driver) fn level_bytes(&self, level: u32) -> u64 {
        level_bytes(
            self.format,
            (self.width >> level).max(1),
            (self.height >> level).max(1),
        )
    }

    /// 全链字节合计（= staging 连排的源长度）。
    #[must_use]
    pub(in crate::driver) fn total_bytes(&self) -> u64 {
        (0..self.mip_levels).map(|l| self.level_bytes(l)).sum()
    }

    /// 从已有链切出 `[target_base_mip..full_mip_levels]` 子链，免去重复编码或重读磁盘。
    #[must_use]
    pub(in crate::driver) fn slice_from(&self, target_base_mip: u32) -> Option<Self> {
        let clamped = target_base_mip.min(self.full_mip_levels.saturating_sub(1));
        if clamped < self.base_mip {
            return None;
        }
        if clamped == self.base_mip {
            return Some(self.clone());
        }
        let rel_start = clamped - self.base_mip;
        let byte_start: usize = (0..rel_start).map(|l| self.level_bytes(l) as usize).sum();
        let data = self.data.get(byte_start..)?.to_vec();
        let (width, height) = mip_extent(self.full_width, self.full_height, clamped);
        let mip_levels = self.full_mip_levels - clamped;
        Some(Self {
            format: self.format,
            base_mip: clamped,
            full_width: self.full_width,
            full_height: self.full_height,
            full_mip_levels: self.full_mip_levels,
            width,
            height,
            mip_levels,
            data,
        })
    }
}

/// alpha 全 255 探测（BC1 只有 1 位二值 alpha，有插值 alpha 就得 BC3）。
#[must_use]
pub(in crate::driver) fn has_alpha(rgba: &[u8]) -> bool {
    rgba.iter().skip(3).step_by(4).any(|&a| a != 255)
}

/// 烘焙：由调用方传入已探测的 `alpha`（避免重复扫像素）→ 选格式 → 源图补到 4 的倍数 →
/// box-filter 逐级减半并逐级编码。
///
/// # Errors
/// 角色不压缩、像素数据不足或 BC7 编码失败。
pub(in crate::driver) fn bake_with_alpha(
    role: TextureRole,
    rgba: &[u8],
    width: u32,
    height: u32,
    alpha: bool,
) -> Result<BakedBcn, BakeError> {
    let started = std::time::Instant::now();
    if width == 0 || height == 0 {
        return Err(BakeError::ZeroDimensions { width, height });
    }
    let Some((format, encoder)) = role.target_spec(alpha) else {
        return Err(BakeError::NotCompressible(role));
    };
    let need = usize::checked_mul(width as usize, height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(BakeError::NotEnoughPixels {
            need: usize::MAX,
            got: rgba.len(),
        })?;
    if rgba.len() < need {
        return Err(BakeError::NotEnoughPixels {
            need,
            got: rgba.len(),
        });
    }
    // 补到 4 的倍数（level-0 红线），mip 链从补后尺寸展开
    let (mut data, mut w, mut h) = pad_rgba8(rgba, width, height);
    let mip_levels = full_mip_chain(w, h);
    // level-0 尺寸先钉住：循环里 w/h 会一路减到末级
    let (level0_w, level0_h) = (w, h);
    // 编码器由封闭枚举 BcnEncoder 决定：BC7 走 texture-compressor，BC1/BC3/BC4/BC5 走 texpresso
    let texpresso_route = encoder.texpresso_route();
    let bc7_settings = texture_compressor::Settings::new(
        texture_compressor::Format::Bc7,
        // Fast：运行时烘焙的时长/质量取舍，与 texpresso RangeFit 同档
        texture_compressor::Effort::Fast,
    );
    let mut out = Vec::with_capacity(
        (0..mip_levels)
            .map(|l| level_bytes(format, (w >> l).max(1), (h >> l).max(1)))
            .sum::<u64>() as usize,
    );
    for level in 0..mip_levels {
        if level > 0 {
            (data, w, h) = downsample_rgba8(&data, w, h);
        }
        let start = out.len();
        out.resize(start + level_bytes(format, w, h) as usize, 0);
        if let Some((enc, params)) = texpresso_route {
            enc.compress(&data, w as usize, h as usize, params, &mut out[start..]);
        } else {
            let view = texture_compressor::ImageView::rgba8(&data, w, h, w as usize * 4)
                .map_err(|e| BakeError::Bc7(e.to_string()))?;
            texture_compressor::encode_into(view, &bc7_settings, &mut out[start..])
                .map_err(|e| BakeError::Bc7(e.to_string()))?;
        }
    }
    debug!(
        "BCn 烘焙: {src_w}×{src_h} → {w}×{h} {format:?} {mip_levels} 级, \
        源 {src}B → 块数据 {dst}B, 耗时 {ms}ms",
        src_w = width,
        src_h = height,
        w = level0_w,
        h = level0_h,
        src = rgba.len(),
        dst = out.len(),
        ms = started.elapsed().as_millis(),
    );
    Ok(BakedBcn {
        format,
        base_mip: 0,
        full_width: level0_w,
        full_height: level0_h,
        full_mip_levels: mip_levels,
        width: level0_w,
        height: level0_h,
        mip_levels,
        data: out,
    })
}

/// 烘焙便捷入口：内部探测 `has_alpha(rgba)` 后委派给 [`bake_with_alpha`]。
///
/// # Errors
/// 角色不压缩、维度为 0、像素数据不足或 BC7 编码失败。
#[cfg(test)]
pub(in crate::driver) fn bake(
    role: TextureRole,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<BakedBcn, BakeError> {
    bake_with_alpha(role, rgba, width, height, has_alpha(rgba))
}

/// 边缘扩展到 4 的倍数（Vulkan 压缩格式 level-0 宽高红线）。UV 0..1 语义随补边
/// 有半 texel 内的微移，属压缩档位预期成本。
#[must_use]
fn pad_rgba8(rgba: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let pw = width.div_ceil(4) * 4;
    let ph = height.div_ceil(4) * 4;
    if pw == width && ph == height {
        return (rgba.to_vec(), width, height);
    }
    let mut out = vec![0u8; (pw * ph * 4) as usize];
    for y in 0..ph {
        let sy = y.min(height - 1) as usize;
        for x in 0..pw {
            let sx = x.min(width - 1) as usize;
            let src = (sy * width as usize + sx) * 4;
            let dst = (y as usize * pw as usize + x as usize) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    (out, pw, ph)
}

/// 2×2 box filter 减半。直接平均 sRGB 字节省 gamma 往返，mip 高级与 GPU 线性域
/// 过滤有细微色差，属压缩档位预期成本（视觉验收把关）。
#[must_use]
fn downsample_rgba8(src: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let w = (width / 2).max(1);
    let h = (height / 2).max(1);
    let mut out = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            // 2×2 邻域，越界侧贴回边界（奇数尺寸末级）
            let xs = [x * 2, (x * 2 + 1).min(width - 1)];
            let ys = [y * 2, (y * 2 + 1).min(height - 1)];
            let dst = (y as usize * w as usize + x as usize) * 4;
            for c in 0..4 {
                let sum: u32 = ys
                    .iter()
                    .flat_map(|&sy| xs.iter().map(move |&sx| (sy, sx)))
                    .map(|(sy, sx)| {
                        src[(sy as usize * width as usize + sx as usize) * 4 + c] as u32
                    })
                    .sum();
                out[dst + c] = (sum / 4) as u8;
            }
        }
    }
    (out, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::transfer_abi::block_bytes;

    #[test]
    fn block_byte_table() {
        assert_eq!(block_bytes(vk::Format::BC1_RGB_UNORM_BLOCK), 8);
        assert_eq!(block_bytes(vk::Format::BC1_RGBA_SRGB_BLOCK), 8);
        assert_eq!(block_bytes(vk::Format::BC4_UNORM_BLOCK), 8);
        assert_eq!(block_bytes(vk::Format::BC3_SRGB_BLOCK), 16);
        assert_eq!(block_bytes(vk::Format::BC5_UNORM_BLOCK), 16);
        assert_eq!(block_bytes(vk::Format::R8G8B8A8_UNORM), 0);
    }

    #[test]
    fn level_byte_math() {
        assert_eq!(level_bytes(vk::Format::BC1_RGB_SRGB_BLOCK, 4, 4), 8);
        assert_eq!(level_bytes(vk::Format::BC1_RGB_SRGB_BLOCK, 2, 2), 8);
        assert_eq!(level_bytes(vk::Format::BC1_RGB_SRGB_BLOCK, 8, 6), 32);
        assert_eq!(level_bytes(vk::Format::BC5_UNORM_BLOCK, 8, 8), 64);
        assert_eq!(level_bytes(vk::Format::BC3_SRGB_BLOCK, 6, 6), 64);
    }

    #[test]
    fn baked_chain_offsets_stay_block_aligned() {
        // 连排各级 offset 必须是块字节数的倍数（bufferOffset 红线）
        let baked = bake(TextureRole::BaseColor, &solid(8, 6, 200, 60, 10), 8, 6).unwrap();
        assert_eq!(baked.format, vk::Format::BC1_RGB_SRGB_BLOCK);
        let mut offset = 0u64;
        for level in 0..baked.mip_levels {
            assert_eq!(offset % 8, 0);
            offset += baked.level_bytes(level);
        }
        assert_eq!(offset, baked.data.len() as u64);
    }

    /// 非方形贴图末级只有一个维度降到 1：level_bytes 必须按 max(1) 记一个块，
    /// 否则 total_bytes 比 data 少一级（staging 少分配、缓存校验永不命中）。
    #[test]
    fn non_square_chain_total_matches_data() {
        let baked = bake(TextureRole::BaseColor, &solid(16, 8, 10, 20, 30), 16, 8).unwrap();
        assert_eq!(baked.total_bytes() as usize, baked.data.len());
        let last = baked.level_bytes(baked.mip_levels - 1);
        assert!(last > 0, "末级仍有块数据，{last}B");
    }

    #[test]
    fn alpha_probe_switches_color_format() {
        assert!(!has_alpha(&solid(4, 4, 10, 20, 30)));
        let mut rgba = solid(4, 4, 10, 20, 30);
        rgba[7] = 128;
        assert!(has_alpha(&rgba));
        let baked = bake(TextureRole::BaseColor, &rgba, 4, 4).unwrap();
        assert_eq!(baked.format, vk::Format::BC3_SRGB_BLOCK);
    }

    #[test]
    fn pad_extends_edges() {
        let (out, w, h) = pad_rgba8(&solid(6, 4, 9, 8, 7), 6, 4);
        assert_eq!((w, h), (8, 4));
        let px = |x: u32, y: u32| (y as usize * 8 + x as usize) * 4;
        assert_eq!(&out[px(0, 0)..px(0, 0) + 3], &[9, 8, 7]);
        assert_eq!(&out[px(6, 0)..px(6, 0) + 3], &[9, 8, 7]); // 贴回 x=5
        assert_eq!(&out[px(5, 0)..px(5, 0) + 3], &[9, 8, 7]);
    }

    #[test]
    fn downsample_averages_block() {
        let (out, w, h) = downsample_rgba8(&solid(2, 2, 100, 50, 0), 2, 2);
        assert_eq!((w, h), (1, 1));
        assert_eq!(&out[..4], &[100, 50, 0, 255]);
    }

    #[test]
    fn bake_round_trips_solid_color() {
        let baked = bake(TextureRole::BaseColor, &solid(4, 4, 200, 60, 10), 4, 4).unwrap();
        assert_eq!(baked.mip_levels, 3); // 4×4 → 4/2/1 全链
        assert_eq!((baked.width, baked.height), (4, 4));
        let px = texpresso::Format::Bc1.decompress_block(&baked.data[..8]);
        for p in px {
            assert!(p[0] > 190 && p[1] < 70 && p[2] < 30, "解块 {p:?}");
            assert_eq!(p[3], 255);
        }
    }

    #[test]
    fn bake_round_trips_bc5_channels() {
        let mut rgba = solid(4, 4, 200, 100, 0);
        for p in rgba.chunks_mut(4) {
            p[0] = 200;
            p[1] = 100;
            p[2] = 0;
        }
        let baked = bake(TextureRole::Normal, &rgba, 4, 4).unwrap();
        assert_eq!(baked.format, vk::Format::BC5_UNORM_BLOCK);
        let px = texpresso::Format::Bc5.decompress_block(&baked.data[..16]);
        for p in px {
            assert!((p[0] as i32 - 200).abs() <= 4, "R 通道 {p:?}");
            assert!((p[1] as i32 - 100).abs() <= 4, "G 通道 {p:?}");
        }
    }

    #[test]
    fn bake_compresses_metallic_roughness_as_bc7() {
        // roughness/metallic 是线性数据通道：必须 BC7_UNORM（非 SRGB），且全链块长对齐
        let rgba = solid(4, 4, 0, 200, 100);
        let baked = bake(TextureRole::MetallicRoughness, &rgba, 4, 4).unwrap();
        assert_eq!(baked.format, vk::Format::BC7_UNORM_BLOCK);
        assert_eq!(baked.data.len() as u64, baked.total_bytes());
    }

    #[test]
    fn bake_rejects_zero_dimensions() {
        assert!(matches!(
            bake(TextureRole::BaseColor, &[], 0, 4),
            Err(BakeError::ZeroDimensions {
                width: 0,
                height: 4
            })
        ));
        assert!(matches!(
            bake(TextureRole::Normal, &[], 4, 0),
            Err(BakeError::ZeroDimensions {
                width: 4,
                height: 0
            })
        ));
    }

    #[test]
    fn tail_base_mip_and_slice_from_match_expected_levels() {
        assert_eq!(tail_base_mip(2048, 2048, 12, 128), 4);
        assert_eq!(tail_base_mip(1024, 1024, 11, 128), 3);
        assert_eq!(tail_base_mip(256, 256, 9, 128), 1);
        assert_eq!(tail_base_mip(128, 128, 8, 128), 0);
        assert_eq!(tail_base_mip(64, 64, 7, 128), 0);

        let full = bake(TextureRole::BaseColor, &solid(32, 16, 40, 80, 120), 32, 16).unwrap();
        let tail = full.slice_from(2).expect("切片 2 应合法");
        assert_eq!(tail.base_mip, 2);
        assert_eq!((tail.width, tail.height), (8, 4));
        assert_eq!((tail.full_width, tail.full_height), (32, 16));
        assert_eq!(tail.mip_levels, full.mip_levels - 2);
        assert_eq!(tail.data.len() as u64, tail.total_bytes());
        assert!(tail.slice_from(1).is_none(), "不能从低清切片反向切出更细级");
    }

    fn solid(width: u32, height: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
        vec![r, g, b, 255]
            .into_iter()
            .cycle()
            .take((width * height * 4) as usize)
            .collect()
    }
}
