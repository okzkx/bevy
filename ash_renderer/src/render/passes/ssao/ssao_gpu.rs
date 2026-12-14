//! SSAO 运行时自治包：收拢 `SsaoPipelines` + `SsaoTargets` + IGN 帧号，统一处理
//! 两阶段初始化、窗口 resize、每帧备料（含自报追踪）与提交后新鲜度发布。

use ash::vk;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout, SetLayouts};
use crate::render::core::device::context::Context;
use crate::render::stats::frame_trace::Prepared;

use super::ssao_frame_draw::SsaoFrameDraw;
use super::ssao_pipelines::SsaoPipelines;
use super::ssao_settings::SsaoSettings;
use super::ssao_targets::SsaoTargets;

/// 上采样双边权重的深度尺度（米）：世界位置差超过这个尺度的邻居权重趋零。
const UPSAMPLE_SIGMA_M: f32 = 0.1;

/// SSAO 初始化阶段 A 产物：在 `SetLayouts` 构建前先创建目标并交出两个 set 布局。
pub struct SsaoStage {
    targets: SsaoTargets,
}

impl SsaoStage {
    /// 创建目标、布局与 1×1 白 dummy，并按初始尺寸建好 AO 图。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let mut targets = SsaoTargets::new(ctx)?;
        targets.ensure(ctx, extent)?;
        Ok(Self { targets })
    }

    /// 供 `SetLayouts` 登记的两个布局（storage + sample）。
    #[must_use]
    pub fn layouts(&self) -> [SetLayout; 2] {
        [self.targets.storage_layout(), self.targets.sample_layout()]
    }

    /// 阶段 B：接入全局 `SetLayouts` 建两条 compute 管线，产出自治资源 [`SsaoGpu`]。
    pub fn finish(self, ctx: &Context, set_layouts: &SetLayouts) -> Result<SsaoGpu> {
        let pipelines = SsaoPipelines::new(ctx, set_layouts)?;
        Ok(SsaoGpu {
            pipelines,
            targets: self.targets,
            frame_index: 0,
        })
    }
}

/// SSAO 自治 GPU 运行时资源。
///
/// 字段声明顺序即 `Drop` 顺序：先拆 `pipelines`，再拆 `targets`（含布局与池）。
#[derive(Resource)]
pub struct SsaoGpu {
    pipelines: SsaoPipelines,
    targets: SsaoTargets,
    /// IGN 旋转扰动的逐帧序号（不做时域累积）。
    frame_index: u32,
}

impl SsaoGpu {
    /// 幂等重建尺寸相关 AO 目标（resize 回调使用）。
    pub fn resize(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.targets.ensure(ctx, extent)
    }

    /// 备料本帧 SSAO：确保目标尺寸匹配，返回 `(自报追踪的录制束, 合成第 7 集采样句柄)`。
    ///
    /// 关档时合成集绑 1×1 白 dummy（乘 1.0 恒等），录制束为 `None`（零命令零屏障）。
    pub fn prepare(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        settings: &SsaoSettings,
        slot: usize,
        frame_set: DescSet,
        gbuffer_set: DescSet,
    ) -> Result<(Prepared<SsaoFrameDraw>, DescSet)> {
        self.targets.ensure(ctx, extent)?;
        let frame_index = self.frame_index;
        self.frame_index = self.frame_index.wrapping_add(1);

        if !settings.enabled {
            return Ok((
                Prepared::disabled("SsaoSettings.enabled=false"),
                self.targets.dummy_sample_set(),
            ));
        }
        let sample_set = self.targets.sample_set(slot);
        let full = self.targets.full_extent();
        let half = self.targets.half_extent();
        if full.width == 0 || full.height == 0 || half.width == 0 || half.height == 0 {
            return Ok((Prepared::skipped("目标未就绪（尺寸为零）"), sample_set));
        }
        let storage_set = if settings.full_res {
            self.targets.full_res_storage_set(slot)
        } else {
            self.targets.storage_set(slot)
        };
        let draw = SsaoFrameDraw::new(
            &self.pipelines,
            frame_set,
            gbuffer_set,
            storage_set,
            half,
            full,
            ssao_push(full, settings, frame_index),
            upsample_push(full),
            settings.full_res,
        );
        Ok((Prepared::recorded(draw), sample_set))
    }

    /// `queue_submit` 成功后发布本槽 AO 新鲜度（供 `ssao_stats` 判读回有效槽）。
    pub fn on_submitted(&mut self, slot: usize, recorded: bool) {
        if recorded {
            self.targets.mark_written(slot);
        }
    }

    /// 仅限 `passes/ssao` 控制面读回与取证使用。
    pub(super) fn targets(&self) -> &SsaoTargets {
        &self.targets
    }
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
    // flags bit0 = 全分辨率诊断模式（见 `ssao.wgsl` 的 `PushSsao`）。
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
