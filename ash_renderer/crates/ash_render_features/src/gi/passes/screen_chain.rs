//! 屏幕消费链录制束（全 2D `8×8` workgroup）：
//! `screen_guide`（1/4 引导预计算）→ `screen_gather`（1/4 切平面抖动查表 + 全彩 L1）→
//! `screen_temporal`（1/4 SVGF-lite 时域重投影 + 3×3 方差钳位）→ `denoise`（À-Trous）→
//! `upsample`（全分辨率双边上采样 + 边缘最近有效邻居兜底）。

use ash::{vk, Device};

use ash_common::bytes::{put_f32, put_u32s};
use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};
use crate::gi::resources::ScgiRoute;

pub const GI_SCREEN_GUIDE_PUSH_SIZE: u32 = 24;
pub const GI_SCREEN_GATHER_PUSH_SIZE: u32 = 32;
pub const GI_SCREEN_TEMPORAL_PUSH_SIZE: u32 = 24;
pub const GI_DENOISE_PUSH_SIZE: u32 = 24;
pub const GI_UPSAMPLE_PUSH_SIZE: u32 = 24;

/// 1/4 屏幕 SVGF-lite 时域混合系数（新帧权重；配合 3×3 1.5σ 盒钳位，兼顾低噪与无残影）。
pub const SCREEN_TEMPORAL_ALPHA: f32 = 0.10;
/// À-Trous 去噪步长序列（1 / 2 / 4 / 8，补足近场大屏空间跨度）。
pub const DENOISE_STEPS: [u32; 4] = [1, 2, 4, 8];

#[derive(Clone, Copy)]
pub struct GiScreenGuideDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_SCREEN_GUIDE_PUSH_SIZE as usize],
    pub groups: (u32, u32),
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub target_set: DescSet,
}

impl GiScreenGuideDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_grid(
                device,
                cb,
                &[self.frame_set, self.gbuffer_set, self.target_set],
                &self.push,
                self.groups,
                Handoff::ComputeReadWrite,
            );
        }
    }
}

#[derive(Clone, Copy)]
pub struct GiScreenGatherDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_SCREEN_GATHER_PUSH_SIZE as usize],
    pub groups: (u32, u32),
    pub frame_set: DescSet,
    pub gi_set: DescSet,
    pub target_set: DescSet,
}

impl GiScreenGatherDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_grid(
                device,
                cb,
                &[self.frame_set, self.gi_set, self.target_set],
                &self.push,
                self.groups,
                Handoff::ComputeReadWrite,
            );
        }
    }
}

#[derive(Clone, Copy)]
pub struct GiScreenTemporalDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_SCREEN_TEMPORAL_PUSH_SIZE as usize],
    pub groups: (u32, u32),
    pub frame_set: DescSet,
    pub gi_set: DescSet,
    pub target_set: DescSet,
}

impl GiScreenTemporalDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_grid(
                device,
                cb,
                &[self.frame_set, self.gi_set, self.target_set],
                &self.push,
                self.groups,
                Handoff::ComputeReadWrite,
            );
        }
    }
}

#[derive(Clone, Copy)]
pub struct GiDenoiseDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_DENOISE_PUSH_SIZE as usize],
    pub groups: (u32, u32),
    pub frame_set: DescSet,
    pub target_set: DescSet,
}

impl GiDenoiseDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_grid(
                device,
                cb,
                &[self.frame_set, self.target_set],
                &self.push,
                self.groups,
                Handoff::ComputeReadWrite,
            );
        }
    }
}

#[derive(Clone, Copy)]
pub struct GiUpsampleDraw {
    pub pass: ComputeHandles,
    pub push: [u8; GI_UPSAMPLE_PUSH_SIZE as usize],
    pub groups: (u32, u32),
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
    pub target_set: DescSet,
}

impl GiUpsampleDraw {
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        unsafe {
            self.pass.record_grid(
                device,
                cb,
                &[self.frame_set, self.gbuffer_set, self.target_set],
                &self.push,
                self.groups,
                Handoff::ComputeReadWrite,
            );
        }
    }
}

/// 组装完的屏幕消费五件套（`guide` + `gather` + `temporal` + `denoise[]` + `upsample`）。
pub(crate) struct ScreenChainDraws {
    pub guide: Option<GiScreenGuideDraw>,
    pub gather: Option<GiScreenGatherDraw>,
    pub temporal: Option<GiScreenTemporalDraw>,
    pub denoise: Vec<GiDenoiseDraw>,
    pub upsample: Option<GiUpsampleDraw>,
}

impl ScreenChainDraws {
    pub(crate) fn empty() -> Self {
        Self {
            guide: None,
            gather: None,
            temporal: None,
            denoise: Vec::new(),
            upsample: None,
        }
    }
}

#[must_use]
pub fn grid_groups_8x8(extent: vk::Extent2D) -> (u32, u32) {
    (
        extent.width.max(1).div_ceil(8),
        extent.height.max(1).div_ceil(8),
    )
}

#[must_use]
pub fn pack_screen_guide_push(
    low: vk::Extent2D,
    full: vk::Extent2D,
    normal_source: u32,
) -> [u8; GI_SCREEN_GUIDE_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_SCREEN_GUIDE_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[low.width, low.height, full.width, full.height, normal_source, 0],
    );
    push
}

#[must_use]
pub fn pack_screen_gather_push(
    low: vk::Extent2D,
    full: vk::Extent2D,
    frame_index: u32,
    normal_source: u32,
    samples: u32,
    irradiance_source: u32,
) -> [u8; GI_SCREEN_GATHER_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_SCREEN_GATHER_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[
            low.width,
            low.height,
            full.width,
            full.height,
            frame_index,
            normal_source,
            samples,
            irradiance_source,
        ],
    );
    push
}

#[must_use]
pub fn pack_screen_temporal_push(
    low: vk::Extent2D,
    history_valid: bool,
    frame_index: u32,
    alpha: f32,
) -> [u8; GI_SCREEN_TEMPORAL_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_SCREEN_TEMPORAL_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[low.width, low.height, u32::from(history_valid), frame_index],
    );
    put_f32(&mut push, 16, alpha);
    push
}

#[must_use]
pub fn pack_denoise_push(
    low: vk::Extent2D,
    full: vk::Extent2D,
    step: u32,
) -> [u8; GI_DENOISE_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_DENOISE_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[low.width, low.height, full.width, full.height, step, 0],
    );
    push
}

#[must_use]
pub fn pack_upsample_push(
    low: vk::Extent2D,
    full: vk::Extent2D,
    mode: u32,
    normal_source: u32,
) -> [u8; GI_UPSAMPLE_PUSH_SIZE as usize] {
    let mut push = [0u8; GI_UPSAMPLE_PUSH_SIZE as usize];
    put_u32s(
        &mut push,
        0,
        &[low.width, low.height, full.width, full.height, mode, normal_source],
    );
    push
}

/// `build_screen_chain` 输入束。
pub(crate) struct ScreenChainCtx<'a> {
    pub(crate) settings: &'a crate::gi::config::GiSettings,
    pub(crate) pipelines: &'a crate::gi::resources::GiPipelines,
    pub(crate) scgi: &'a crate::gi::resources::ScgiTargets,
    pub(crate) slot: usize,
    pub(crate) extent: vk::Extent2D,
    pub(crate) frame_index: u32,
    pub(crate) irradiance_source: u32,
    pub(crate) history_valid: bool,
    pub(crate) screen_temporal_alpha: f32,
    pub(crate) frame_set: DescSet,
    pub(crate) gi_set: DescSet,
    pub(crate) gbuffer_set: DescSet,
}

/// 按 `denoise_passes` 与静态路由规则组装屏幕消费五件套（`hist[curr]` 永不被空间去噪污染）。
#[must_use]
pub(crate) fn build_screen_chain(ctx: ScreenChainCtx<'_>) -> ScreenChainDraws {
    let ScreenChainCtx {
        settings,
        pipelines,
        scgi,
        slot,
        extent,
        frame_index,
        irradiance_source,
        history_valid,
        screen_temporal_alpha,
        frame_set,
        gi_set,
        gbuffer_set,
    } = ctx;
    let low = scgi.low_extent();
    if low.width == 0 || low.height == 0 {
        return ScreenChainDraws::empty();
    }
    let low_grid = grid_groups_8x8(low);
    let full_grid = grid_groups_8x8(extent);
    let route = |r: ScgiRoute| scgi.route_set(slot, frame_index, r);

    let guide = GiScreenGuideDraw {
        pass: pipelines.screen_guide(),
        push: pack_screen_guide_push(low, extent, settings.normal_source),
        groups: low_grid,
        frame_set,
        gbuffer_set,
        target_set: route(ScgiRoute::Tmp1ToTmp0),
    };
    let gather = GiScreenGatherDraw {
        pass: pipelines.screen_gather(),
        push: pack_screen_gather_push(
            low,
            extent,
            frame_index,
            settings.normal_source,
            settings.lookup_samples,
            irradiance_source,
        ),
        groups: low_grid,
        frame_set,
        gi_set,
        target_set: route(ScgiRoute::Tmp1ToTmp0),
    };
    let temporal = GiScreenTemporalDraw {
        pass: pipelines.screen_temporal(),
        push: pack_screen_temporal_push(low, history_valid, frame_index, screen_temporal_alpha),
        groups: low_grid,
        frame_set,
        gi_set,
        target_set: route(ScgiRoute::Tmp0ToHist),
    };
    let denoise: Vec<GiDenoiseDraw> = (0..settings.denoise_passes)
        .map(|k| {
            let r = if k == 0 {
                ScgiRoute::HistToTmp1
            } else if k % 2 == 1 {
                ScgiRoute::Tmp1ToTmp0
            } else {
                ScgiRoute::Tmp0ToTmp1
            };
            GiDenoiseDraw {
                pass: pipelines.denoise(),
                push: pack_denoise_push(
                    low,
                    extent,
                    DENOISE_STEPS[k as usize % DENOISE_STEPS.len()],
                ),
                groups: low_grid,
                frame_set,
                target_set: route(r),
            }
        })
        .collect();
    let upsample_route = if settings.denoise_passes == 0 {
        ScgiRoute::HistToTmp1
    } else if settings.denoise_passes % 2 == 1 {
        ScgiRoute::Tmp1ToTmp0
    } else {
        ScgiRoute::Tmp0ToTmp1
    };
    let upsample = GiUpsampleDraw {
        pass: pipelines.upsample(),
        push: pack_upsample_push(
            low,
            extent,
            u32::from(settings.upsample_bilinear),
            settings.normal_source,
        ),
        groups: full_grid,
        frame_set,
        gbuffer_set,
        target_set: route(upsample_route),
    };
    ScreenChainDraws {
        guide: Some(guide),
        gather: Some(gather),
        temporal: Some(temporal),
        denoise,
        upsample: Some(upsample),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gather_and_temporal_push_layouts() {
        let push = pack_screen_gather_push(
            vk::Extent2D { width: 480, height: 270 },
            vk::Extent2D { width: 1920, height: 1080 },
            42,
            1,
            3,
            2,
        );
        let words: Vec<u32> = push
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        assert_eq!(words, vec![480, 270, 1920, 1080, 42, 1, 3, 2]);
        let tp = pack_screen_temporal_push(vk::Extent2D { width: 400, height: 225 }, true, 7, 0.22);
        assert_eq!(u32::from_le_bytes(tp[8..12].try_into().unwrap()), 1);
        assert!((f32::from_le_bytes(tp[16..20].try_into().unwrap()) - 0.22).abs() < 1e-6);
        assert_eq!(
            grid_groups_8x8(vk::Extent2D { width: 400, height: 225 }),
            (50, 29)
        );
        let up = pack_upsample_push(
            vk::Extent2D { width: 480, height: 270 },
            vk::Extent2D { width: 1920, height: 1080 },
            0,
            1,
        );
        assert_eq!(u32::from_le_bytes(up[16..20].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(up[20..24].try_into().unwrap()), 1);
    }
}
