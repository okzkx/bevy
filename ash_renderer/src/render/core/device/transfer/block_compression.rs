//! 块压缩格式的块算术：块字节数、一级 mip 字节数与格式判定。

use ash::vk;

/// 块压缩格式的块字节数：BC1/BC4 每块 8B，其余家族成员 16B；非压缩格式返回 0。
#[must_use]
pub fn block_bytes(format: vk::Format) -> u32 {
    match format {
        vk::Format::BC1_RGB_UNORM_BLOCK
        | vk::Format::BC1_RGB_SRGB_BLOCK
        | vk::Format::BC1_RGBA_UNORM_BLOCK
        | vk::Format::BC1_RGBA_SRGB_BLOCK
        | vk::Format::BC4_UNORM_BLOCK => 8,
        vk::Format::BC2_UNORM_BLOCK
        | vk::Format::BC2_SRGB_BLOCK
        | vk::Format::BC3_UNORM_BLOCK
        | vk::Format::BC3_SRGB_BLOCK
        | vk::Format::BC5_UNORM_BLOCK
        | vk::Format::BC6H_SFLOAT_BLOCK
        | vk::Format::BC6H_UFLOAT_BLOCK
        | vk::Format::BC7_UNORM_BLOCK
        | vk::Format::BC7_SRGB_BLOCK => 16,
        _ => 0,
    }
}

/// 一级 mip 的压缩字节数：`ceil(w/4) × ceil(h/4)` 块 × 块字节（宽高按像素算，
/// 末级小于 4 的也是整块）。非压缩格式返回 0（无意义，勿用）。
#[must_use]
pub fn level_bytes(format: vk::Format, width: u32, height: u32) -> u64 {
    u64::from(block_bytes(format)) * u64::from(width.div_ceil(4)) * u64::from(height.div_ceil(4))
}

/// 是否块压缩格式（Vulkan 纹理压缩三族的块算术与 blit 限制都由它分叉）。
#[must_use]
pub fn is_block_compressed(format: vk::Format) -> bool {
    block_bytes(format) > 0
}
