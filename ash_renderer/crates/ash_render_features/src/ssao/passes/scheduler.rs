//! SSAO 帧备料调度与 push 常量打包。

use ash::vk;

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::stats::prepared::Prepared;

use super::super::config::SsaoSettings;
use super::super::resources::{SsaoPipelines, SsaoTargets};
use super::frame_draw::SsaoFrameDraw;

/// 上采样双边权重的深度尺度（米）：视深差超过该尺度的邻居权重指数衰减。
const UPSAMPLE_SIGMA_M: f32 = 0.1;

/// `SsaoGpu::prepare` 的结构化帧入参。
pub struct SsaoPrepareInput<'a> {
    pub extent: vk::Extent2D,
    pub settings: &'a SsaoSettings,
    pub slot: usize,
    pub frame_set: DescSet,
    pub gbuffer_set: DescSet,
}

/// 根据设置与当前目标尺寸产出 `(自报追踪的录制束, 合成第 7 集采样句柄)`。
pub(crate) fn prepare_ssao_draw(
    targets: &SsaoTargets,
    pipelines: &SsaoPipelines,
    input: &SsaoPrepareInput<'_>,
    frame_index: u32,
) -> (Prepared<SsaoFrameDraw>, DescSet) {
    if !input.settings.enabled {
        return (
            Prepared::disabled("SsaoSettings.enabled=false"),
            targets.dummy_sample_set(),
        );
    }
    let full = targets.full_extent();
    let half = targets.half_extent();
    if full.width == 0 || full.height == 0 || half.width == 0 || half.height == 0 {
        return (
            Prepared::skipped("目标未就绪（尺寸为零）"),
            targets.dummy_sample_set(),
        );
    }
    let sample_set = targets.sample_set(input.slot);
    let storage_set = if input.settings.full_res {
        targets.full_res_storage_set(input.slot)
    } else {
        targets.storage_set(input.slot)
    };
    let draw = SsaoFrameDraw {
        ssao: pipelines.ssao(),
        denoise: pipelines.denoise(),
        upsample: pipelines.upsample(),
        frame_set: input.frame_set,
        gbuffer_set: input.gbuffer_set,
        storage_set,
        half,
        full,
        ssao_push: ssao_push(full, input.settings, frame_index),
        upsample_push: upsample_push(full),
        full_res: input.settings.full_res,
    };
    (Prepared::recorded(draw), sample_set)
}

/// `PushSsao`（32B）：full_w/full_h、radius_m、bias、intensity、steps、frame、flags。
fn ssao_push(full: vk::Extent2D, settings: &SsaoSettings, frame_index: u32) -> [u8; 32] {
    let mut push = [0u8; 32];
    push[0..4].copy_from_slice(&full.width.to_ne_bytes());
    push[4..8].copy_from_slice(&full.height.to_ne_bytes());
    push[8..12].copy_from_slice(&settings.radius_m.to_ne_bytes());
    push[12..16].copy_from_slice(&settings.bias.to_ne_bytes());
    push[16..20].copy_from_slice(&settings.intensity.to_ne_bytes());
    push[20..24].copy_from_slice(&settings.steps.max(1).to_ne_bytes());
    push[24..28].copy_from_slice(&frame_index.to_ne_bytes());
    let flags = u32::from(settings.full_res) | (u32::from(settings.freeze_rotation) << 1);
    push[28..32].copy_from_slice(&flags.to_ne_bytes());
    push
}

/// `PushUpsample`（16B）：full_w/full_h、sigma、pad。
fn upsample_push(full: vk::Extent2D) -> [u8; 16] {
    let mut push = [0u8; 16];
    push[0..4].copy_from_slice(&full.width.to_ne_bytes());
    push[4..8].copy_from_slice(&full.height.to_ne_bytes());
    push[8..12].copy_from_slice(&UPSAMPLE_SIGMA_M.to_ne_bytes());
    push
}
