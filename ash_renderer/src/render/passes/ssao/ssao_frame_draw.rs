use ash::{vk, Device};

use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::record::compute::{ComputeHandles, Handoff};

use super::ssao_pipelines::SsaoPipelines;

/// 一帧的 SSAO 录制束：两段 dispatch 的句柄、三个描述符集与两段 push。
///
/// 关档时不存在于 [`RenderFeatures`](crate::render::RenderFeatures) 里（`None`），
/// 所以「关档零命令、零屏障」是类型上就成立的，不靠运行时 if。
pub struct SsaoFrameDraw {
    ssao: ComputeHandles,
    upsample: ComputeHandles,
    frame_set: DescSet,
    gbuffer_set: DescSet,
    storage_set: DescSet,
    half: vk::Extent2D,
    full: vk::Extent2D,
    ssao_push: [u8; 32],
    upsample_push: [u8; 16],
    /// 全分辨率诊断模式：只录一段（SSAO 直接写全分辨率），跳过上采样（对照用）。
    full_res: bool,
}

impl SsaoFrameDraw {
    #[expect(
        clippy::too_many_arguments,
        reason = "逐项对应一帧的绑定与两段 push 字节，成组打包反而要再造一个与录制无关的结构"
    )]
    pub(crate) fn new(
        pipelines: &SsaoPipelines,
        frame_set: DescSet,
        gbuffer_set: DescSet,
        storage_set: DescSet,
        half: vk::Extent2D,
        full: vk::Extent2D,
        ssao_push: [u8; 32],
        upsample_push: [u8; 16],
        full_res: bool,
    ) -> Self {
        Self {
            ssao: pipelines.ssao(),
            upsample: pipelines.upsample(),
            frame_set,
            gbuffer_set,
            storage_set,
            half,
            full,
            ssao_push,
            upsample_push,
            full_res,
        }
    }

    /// 录两段 dispatch：半分辨率 AO（写）→ 全分辨率 AO（读半写全）。
    ///
    /// 断点屏障：第一段末尾把半分辨率 AO 从「compute 写」转成「compute 读写」，
    /// 第二段末尾把全分辨率 AO 转成「compute|片元读」，供合成 pass 的 `textureLoad`。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        // 全分辨率诊断模式：SSAO 直接写全分辨率 AO，没有第二段 dispatch——对照口径
        // 里「全分辨率参照」不该再被一次上采样改动。
        let targets = [self.frame_set, self.gbuffer_set, self.storage_set];
        if self.full_res {
            self.ssao.record_grid(
                device,
                cb,
                &targets,
                &self.ssao_push,
                groups_of(self.full),
                Handoff::ComputeFragmentRead,
            );
            return;
        }
        self.ssao.record_grid(
            device,
            cb,
            &targets,
            &self.ssao_push,
            groups_of(self.half),
            Handoff::ComputeReadWrite,
        );
        self.upsample.record_grid(
            device,
            cb,
            &[self.frame_set, self.gbuffer_set, self.storage_set],
            &self.upsample_push,
            groups_of(self.full),
            Handoff::ComputeFragmentRead,
        );
    }
}

/// 8×8 workgroup 覆盖给定 extent 需要的 dispatch 组数（至少 1 组）。
fn groups_of(extent: vk::Extent2D) -> (u32, u32) {
    (
        extent.width.div_ceil(8).max(1),
        extent.height.div_ceil(8).max(1),
    )
}
