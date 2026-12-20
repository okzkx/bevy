//! 延迟光照与后处理的帧侧取用束（[`PostInput`]）：薄委托给 [`PostGpu::prepare`]。

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::ResultTierExt,
    render::{
        AutoWbState, BloomSettings, ColorGradingSettings, ColorScopeSettings, Context,
        ExposureSettings, GBufferGpu, PostGpu, PostPrepareInput, PostPrepared, RenderMode,
        SmaaSettings, TodGradeState,
    },
};

/// G-buffer 与后处理链取用束（自治 `GBufferGpu` + `PostGpu` 两项 GPU 资源 + 纯数据设置）。
#[derive(SystemParam)]
pub(in crate::driver) struct PostInput<'w> {
    pub(in crate::driver) gbuffer: ResMut<'w, GBufferGpu>,
    pub(in crate::driver) gpu: ResMut<'w, PostGpu>,
    pub(in crate::driver) bloom_settings: Res<'w, BloomSettings>,
    pub(in crate::driver) smaa_settings: Res<'w, SmaaSettings>,
    pub(in crate::driver) exposure_settings: Res<'w, ExposureSettings>,
    pub(in crate::driver) color_scope_settings: ResMut<'w, ColorScopeSettings>,
    pub(in crate::driver) grading_settings: ResMut<'w, ColorGradingSettings>,
    pub(in crate::driver) tod: ResMut<'w, TodGradeState>,
    pub(in crate::driver) auto_wb: ResMut<'w, AutoWbState>,
    pub(in crate::driver) ctx: Res<'w, Context>,
    pub(in crate::driver) time: Res<'w, Time>,
}

impl PostInput<'_> {
    /// 整链帧备料：单次写入 4 份帧槽 UBO / 描述符绑定，并组装 `PostChainDraw` 与子段追踪。
    pub(in crate::driver) fn prepare(
        &mut self,
        slot: usize,
        display_mode: RenderMode,
        streaming_active: bool,
    ) -> Result<PostPrepared, BevyError> {
        let dt = self.time.delta_secs().clamp(1.0 / 240.0, 0.1);
        let hdr_view = self.gbuffer.hdr_view(slot);
        let gbuffer_sampled_set = self.gbuffer.sampled_set(slot);
        let gbuffer_sampler = self.gbuffer.sampler();
        let mut exposure = *self.exposure_settings;
        // 仅流式进场活跃期间温和限速自动曝光，抑制白模与贴图陆续到位期的曝光拉扯；稳态零改动。
        if streaming_active {
            exposure.rate_darken = exposure.rate_darken.min(1.0);
            exposure.rate_brighten = exposure.rate_brighten.min(0.6);
        }
        self.gpu
            .prepare(
                &self.ctx,
                PostPrepareInput {
                    slot,
                    dt,
                    display_mode,
                    hdr_view,
                    gbuffer_sampled_set,
                    gbuffer_sampler,
                    bloom: &self.bloom_settings,
                    smaa: &self.smaa_settings,
                    exposure: &exposure,
                    grading: &self.grading_settings,
                    tod: &self.tod,
                    auto_wb: &self.auto_wb,
                    color_scope: &mut self.color_scope_settings,
                },
            )
            .or_fatal("后处理链帧备料失败，渲染链无法继续")
    }
}
