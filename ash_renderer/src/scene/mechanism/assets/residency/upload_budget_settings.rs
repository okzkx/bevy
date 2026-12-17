//! 主线程分帧上传预算与贴图渐进式 Mipmap 流送参数（跨层共享资源：BRP/面板写，上传链只读）。

use bevy::prelude::Resource;

/// 默认每帧上传准备 CPU 预算（毫秒）。
pub const DEFAULT_MAX_FRAME_MS: f32 = 6.0;
/// 默认每帧上传 staging 字节预算（16 MiB）。
pub const DEFAULT_MAX_BYTES_PER_FRAME: u64 = 16 * 1024 * 1024;
/// 默认每帧网格上传上限（个）。
pub const DEFAULT_MAX_MESHES_PER_FRAME: usize = 64;
/// 默认每帧贴图上传上限（张）。
pub const DEFAULT_MAX_IMAGES_PER_FRAME: usize = 16;
/// 默认低清保底尾部 Mip 尺寸上限（像素；128×128 全场常驻仅几 MiB）。
pub const DEFAULT_TAIL_MAX_DIM: u32 = 128;

/// 每帧上传预算与贴图 Mip 流送设置。
#[derive(Resource, Clone, Copy, Debug)]
pub struct UploadBudgetSettings {
    /// 是否启用每帧上传预算门控（false = 单帧全量上传，作对照或离线导入）。
    pub enabled: bool,
    /// 每帧 CPU 侧上传准备耗时上限（毫秒；0 = 不限）。
    pub max_frame_ms: f32,
    /// 每帧 staging 传输字节上限（字节；0 = 不限）。
    pub max_bytes_per_frame: u64,
    /// 每帧最多转换并上传多少个网格（0 = 不限）。
    pub max_meshes_per_frame: usize,
    /// 每帧最多上传或换槽多少张贴图（0 = 不限）。
    pub max_images_per_frame: usize,
    /// 是否启用渐进式 Mipmap 流送（先上传低清尾部保底，再按需无缝升至 Mip 0，超预算降级不退白图）。
    pub mip_streaming_enabled: bool,
    /// 低清尾部保底的最大边长（像素，默认 128；会夹到 [32, 512]）。
    pub tail_max_dim: u32,
}

impl Default for UploadBudgetSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_frame_ms: DEFAULT_MAX_FRAME_MS,
            max_bytes_per_frame: DEFAULT_MAX_BYTES_PER_FRAME,
            max_meshes_per_frame: DEFAULT_MAX_MESHES_PER_FRAME,
            max_images_per_frame: DEFAULT_MAX_IMAGES_PER_FRAME,
            mip_streaming_enabled: true,
            tail_max_dim: DEFAULT_TAIL_MAX_DIM,
        }
    }
}

impl UploadBudgetSettings {
    /// 将所有运行期可调参数夹到安全有效范围，拒绝 NaN/负值。
    #[allow(dead_code)]
    pub fn clamp_all(&mut self) {
        if !self.max_frame_ms.is_finite() || self.max_frame_ms < 0.0 {
            self.max_frame_ms = DEFAULT_MAX_FRAME_MS;
        } else {
            self.max_frame_ms = self.max_frame_ms.min(200.0);
        }
        self.tail_max_dim = self.tail_max_dim.clamp(32, 512);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_all_normalizes_invalid_values() {
        let mut s = UploadBudgetSettings {
            max_frame_ms: f32::NAN,
            tail_max_dim: 8,
            ..Default::default()
        };
        s.clamp_all();
        assert_eq!(s.max_frame_ms, DEFAULT_MAX_FRAME_MS);
        assert_eq!(s.tail_max_dim, 32);

        s.max_frame_ms = 999.0;
        s.tail_max_dim = 4096;
        s.clamp_all();
        assert_eq!(s.max_frame_ms, 200.0);
        assert_eq!(s.tail_max_dim, 512);
    }
}
