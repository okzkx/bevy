//! 自动曝光双段 compute（测光 + 时域适应）录制束。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};

use super::super::config::measure_groups;

/// 一帧的曝光录制输入：测光 + 适应两条 dispatch。
#[derive(Clone, Copy)]
pub(crate) struct ExposureDraw {
    pub measure: ComputeHandles,
    pub adapt: ComputeHandles,
    pub set: DescSet,
}

impl ExposureDraw {
    /// 录测光 → 适应两条 dispatch。
    ///
    /// 交接屏障：测光写 → 适应读（compute→compute），适应写 → tonemap/scope 读（compute→compute|fragment）。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.measure.record(
                device,
                cb,
                &[self.set],
                &[],
                measure_groups(),
                Handoff::ComputeRead,
            );
            self.adapt.record(
                device,
                cb,
                &[self.set],
                &[],
                1,
                Handoff::ComputeFragmentRead,
            );
        }
    }
}
