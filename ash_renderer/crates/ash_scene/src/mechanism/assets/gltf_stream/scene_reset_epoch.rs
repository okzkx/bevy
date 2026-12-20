//! 场景卸载复位代数信号：由 `ash_scene` 在卸载当前场景时单调递增，
//! 供上传链（取消后台 BCn 积压）与驱动/渲染侧（清空包围盒缓存、复位自动曝光/SCGI/阴影缓存）
//! 按代次单次消费，保持 `ash_scene` 零 Vulkan / 零驱动反向依赖。

use bevy::prelude::*;

/// 单调递增的场景复位代数资源。
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneResetEpoch {
    epoch: u64,
}

impl SceneResetEpoch {
    /// 当前场景复位代数。
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// 推进一次场景复位代数并返回新值。
    pub fn bump(&mut self) -> u64 {
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }
}
