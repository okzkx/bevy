//! 一帧 Hi-Z 的录制输入束：② 读两帧前金字塔做遮挡 + ⑥ 归约重写本帧槽金字塔。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;

use super::super::resources::HizPyramid;
use super::hiz_reduce::HizReducePass;
use super::occlusion::OcclusionDraw;

/// 一帧 Hi-Z 的录制输入（帧备料组装，`record_frame` 消费）。
pub struct HizFrameDraw<'a> {
    /// 遮挡测试（关闭/降级/空场为 `None`）。
    pub occlusion: Option<OcclusionDraw>,
    /// 金字塔目标本体。
    pub pyramid: &'a HizPyramid,
    /// 金字塔归约管线。
    pub reduce: &'a HizReducePass,
}

impl HizFrameDraw<'_> {
    /// ② 段：读视锥标记与两帧前的金字塔做遮挡（跳过时不录）。
    pub fn record_occlusion(&self, device: &Device, cb: vk::CommandBuffer, instance_set: DescSet) {
        if let Some(occlusion) = &self.occlusion {
            occlusion.record(device, cb, instance_set);
        }
    }

    /// ⑥ 段：逐级重写本帧槽金字塔。
    pub fn record_reduction(&self, device: &Device, cb: vk::CommandBuffer, slot: usize) {
        self.reduce.record(device, cb, self.pyramid, slot);
    }
}
