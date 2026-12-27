//! 一帧的 SSAO 录制束（半分辨率采样 + 双边上采样两段 compute dispatch）。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};

/// 一帧的 SSAO 录制束：半分辨率采样 → 半分辨率双边去噪 → 全分辨率双边上采样三段 dispatch。
pub struct SsaoFrameDraw {
    pub(crate) ssao: ComputeHandles,
    pub(crate) denoise: ComputeHandles,
    pub(crate) upsample: ComputeHandles,
    pub(crate) frame_set: DescSet,
    pub(crate) gbuffer_set: DescSet,
    pub(crate) storage_set: DescSet,
    pub(crate) half: vk::Extent2D,
    pub(crate) full: vk::Extent2D,
    pub(crate) ssao_push: [u8; 32],
    pub(crate) upsample_push: [u8; 16],
    /// 全分辨率诊断模式：只录一段（SSAO 直接写全分辨率），跳过半分辨率去噪与上采样。
    pub(crate) full_res: bool,
}

impl SsaoFrameDraw {
    /// 录三段 dispatch：半分辨率 AO（写 b0）→ 半分辨率双边去噪（b0→b2）→ 全分辨率双边上采样（b2→b1）。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        let sets = [self.frame_set, self.gbuffer_set, self.storage_set];
        unsafe {
            if self.full_res {
                self.ssao.record_grid(
                    device,
                    cb,
                    &sets,
                    &self.ssao_push,
                    groups_of(self.full),
                    Handoff::ComputeFragmentRead,
                );
                return;
            }
            self.ssao.record_grid(
                device,
                cb,
                &sets,
                &self.ssao_push,
                groups_of(self.half),
                Handoff::ComputeReadWrite,
            );
            self.denoise.record_grid(
                device,
                cb,
                &sets,
                &self.upsample_push,
                groups_of(self.half),
                Handoff::ComputeReadWrite,
            );
            self.upsample.record_grid(
                device,
                cb,
                &sets,
                &self.upsample_push,
                groups_of(self.full),
                Handoff::ComputeFragmentRead,
            );
        }
    }
}

/// 8×8 workgroup 覆盖给定 extent 需要的 dispatch 组数（至少 1 组）。
fn groups_of(extent: vk::Extent2D) -> (u32, u32) {
    (
        extent.width.div_ceil(8).max(1),
        extent.height.div_ceil(8).max(1),
    )
}
