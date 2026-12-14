//! 延迟光照与后处理的帧侧单元：取用束（`PostInput`）与帧槽 UBO 写入、
//! Bloom / Exposure / ColorScope / SMAA 录制输入准备（含自报追踪）。

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::{bytes::put_f32s, error_syntax::ResultTierExt},
    render::{
        build_color_grading_params, pack_bloom_params, pack_color_grading_params,
        resolve_effective, AutoWbState, BloomFrameDraw, BloomParamsData, BloomSettings,
        ColorGradingParamsData, ColorGradingSettings, ColorScopeBindings, ColorScopeDraw,
        ColorScopeSettings, Context, ExposureDraw, ExposureParamsData, ExposureSettings,
        GBufferGpu, PostGpu, Prepared, RenderMode, SegmentOutcome, SmaaEdgeBlendDraw, SmaaNbDraw,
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
    pub(in crate::driver) tod: Res<'w, TodGradeState>,
    pub(in crate::driver) auto_wb: Res<'w, AutoWbState>,
    pub(in crate::driver) ctx: Res<'w, Context>,
    pub(in crate::driver) time: Res<'w, Time>,
}

impl PostInput<'_> {
    /// 后处理帧槽 UBO：Bloom / SmaaInfo / Exposure / ColorGrading + HDR 绑定。
    pub(in crate::driver) fn write_slot_ubos(&mut self, slot: usize) -> Result<(), BevyError> {
        let bloom_data = BloomParamsData {
            strength: self.bloom_settings.strength,
            enabled: f32::from(self.bloom_settings.enabled),
            tonemap: f32::from(self.bloom_settings.tonemap),
            curve: self.bloom_settings.curve.as_f32(),
            gain: self.bloom_settings.gain,
            tonemap_strength: self.bloom_settings.tonemap_strength,
        };
        let smaa_enabled = f32::from(self.smaa_settings.enabled);
        let dt = self.time.delta_secs().clamp(1.0 / 240.0, 0.1);
        let exposure_data = ExposureParamsData {
            mode: self.exposure_settings.mode.as_u32(),
            key: self.exposure_settings.key,
            min_scale: self.exposure_settings.min_scale,
            max_scale: self.exposure_settings.max_scale,
            rate_brighten: self.exposure_settings.rate_brighten,
            rate_darken: self.exposure_settings.rate_darken,
            dt,
        };
        let grading_params = self.grading_params();
        let hdr_view = self.gbuffer.hdr_view(slot);
        let ctx = &self.ctx;

        let parts = self.gpu.parts_mut();
        parts
            .bloom
            .ubo(slot)
            .write(0, &pack_bloom_params(&bloom_data))
            .or_fatal("Bloom 参数 UBO 写失败，渲染链无法继续")?;
        let ldr = parts.smaa.ldr_extent();
        let (sw, sh) = (ldr.width.max(1), ldr.height.max(1));
        let mut smaa_info = [0u8; 32];
        put_f32s(
            &mut smaa_info,
            0,
            &[
                1.0 / sw as f32,
                1.0 / sh as f32,
                sw as f32,
                sh as f32,
                smaa_enabled,
                0.0,
                0.0,
                0.0,
            ],
        );
        parts
            .smaa
            .info_mut(slot)
            .write(0, &smaa_info)
            .or_fatal("SmaaInfo UBO 写失败，渲染链无法继续")?;
        parts
            .exposure
            .write_params(slot, &exposure_data)
            .or_fatal("曝光参数 UBO 写失败，渲染链无法继续")?;
        parts
            .grading
            .write(slot, &pack_color_grading_params(&grading_params))
            .or_fatal("校色参数 UBO 写失败，渲染链无法继续")?;
        parts
            .exposure
            .bind_hdr(ctx, slot, hdr_view)
            .or_fatal("曝光描述符集写失败，渲染链无法继续")
    }

    /// 本帧校色参数（TOD 非中性时覆盖色温/EV/对比/饱和，自动白平衡增益叠加）。
    pub(in crate::driver) fn grading_params(&self) -> ColorGradingParamsData {
        let effective = resolve_effective(&self.grading_settings, &self.tod);
        build_color_grading_params(&self.grading_settings, &effective, self.auto_wb.gain)
    }

    /// 颜色校验 B 域要用的 EV：校色关（或全中性）时恒 0，保证与 present 同式。
    pub(in crate::driver) fn grading_scope_ev(&self) -> f32 {
        let params = self.grading_params();
        if params.active > 0.5 {
            params.ev_log2
        } else {
            0.0
        }
    }

    /// 自报 tonemap 子行追踪结论。
    pub(in crate::driver) fn tonemap_outcome(&self) -> SegmentOutcome {
        if self.bloom_settings.tonemap {
            SegmentOutcome::Recorded
        } else {
            SegmentOutcome::Disabled("tonemap 关（线性钳位）")
        }
    }
}

/// 自动曝光帧录制输入与自报追踪：仅 Lambert 模式测光，调试模式跳过并改绑中性倍数 1。
pub(in crate::driver) fn exposure_draw(
    post: &mut PostInput,
    render_mode: RenderMode,
    slot: usize,
) -> Prepared<ExposureDraw> {
    if render_mode != RenderMode::Lambert {
        return Prepared::skipped("仅 Lambert 模式测光");
    }
    let parts = post.gpu.parts_mut();
    Prepared::recorded(ExposureDraw {
        measure: parts.exposure_pipelines.measure(),
        adapt: parts.exposure_pipelines.adapt(),
        set: parts.exposure.set(slot),
        state_set: parts.exposure.state_set(slot),
    })
}

/// Bloom 链录制输入与自报追踪。
pub(in crate::driver) fn bloom_draw(
    post: &mut PostInput,
    slot: usize,
) -> Prepared<BloomFrameDraw> {
    if !post.bloom_settings.enabled {
        return Prepared::disabled("BloomSettings.enabled=false");
    }
    let gbuffer_set = post.gbuffer.sampled_set(slot);
    let parts = post.gpu.parts_mut();
    let (targets, pipelines) = (&*parts.bloom, parts.bloom_pipelines);
    Prepared::recorded(BloomFrameDraw {
        prefilter: pipelines.prefilter_rec(),
        down: pipelines.down_rec(),
        up: pipelines.up_rec(),
        gbuffer_set,
        down_sets: std::array::from_fn(|i| targets.set_down(i + 1, slot)),
        up_sets: std::array::from_fn(|i| targets.set_up(i, slot)),
        images_down: std::array::from_fn(|i| targets.down_image(i)),
        images_up: std::array::from_fn(|i| targets.up_image(i)),
        views_down: std::array::from_fn(|i| targets.down_view(i)),
        views_up: std::array::from_fn(|i| targets.up_view(i)),
        extents: std::array::from_fn(|i| targets.level_extent(i)),
    })
}

/// SMAA 录制输入与子行追踪。
pub(in crate::driver) fn smaa_draws(
    post: &mut PostInput,
    slot: usize,
) -> (Option<SmaaEdgeBlendDraw>, SmaaNbDraw, SegmentOutcome) {
    let enabled = post.smaa_settings.enabled;
    let parts = post.gpu.parts_mut();
    let (targets, pipelines) = (&*parts.smaa, parts.smaa_pipelines);
    let edge_blend = enabled.then(|| SmaaEdgeBlendDraw {
        edge: pipelines.edge_rec(),
        blend: pipelines.blend_rec(),
        edge_set: targets.set_edge(slot),
        blend_set: targets.set_blend(slot),
        edges_view: targets.edges_view(slot),
        edges_image: targets.edges_image(slot),
        blend_view: targets.blend_view(slot),
        blend_image: targets.blend_image(slot),
        extent: targets.ldr_extent(),
    });
    let nb = SmaaNbDraw {
        nb: pipelines.neighborhood_rec(),
        nb_set: targets.set_nb(slot),
        ldr_view: targets.ldr_view(slot),
        ldr_image: targets.ldr_image(slot),
        ldr_extent: targets.ldr_extent(),
    };
    let outcome = if enabled {
        SegmentOutcome::Recorded
    } else {
        SegmentOutcome::Disabled("SmaaSettings.enabled=false")
    };
    (edge_blend, nb, outcome)
}

/// 颜色校验采样录制输入与自报追踪。
pub(in crate::driver) fn color_scope_draw(
    post: &mut PostInput,
    slot: usize,
    chain_active: bool,
    ev: f32,
) -> Result<Prepared<ColorScopeDraw>, BevyError> {
    let request_once = post.color_scope_settings.once;
    if !(post.color_scope_settings.enabled || request_once) {
        return Ok(Prepared::disabled("ColorScopeSettings.enabled=false"));
    }
    if !chain_active {
        return Ok(Prepared::skipped("需 Lambert 且 tonemap 开"));
    }
    if request_once {
        post.color_scope_settings.once = false;
    }
    let hdr_view = post.gbuffer.hdr_view(slot);
    let blit_sampler = post.gbuffer.targets().sampler();
    let ctx = &post.ctx;
    let parts = post.gpu.parts_mut();
    let extent = parts.smaa.ldr_extent();
    let frame_index = parts
        .color_scope
        .begin_frame(slot)
        .or_fatal("颜色校验 bins 槽号越界，渲染链无法继续")?;
    let bindings = ColorScopeBindings {
        hdr: hdr_view,
        blit_sampler,
        bloom: parts.bloom.up_view(0),
        bloom_sampler: parts.bloom.sampler(),
        bloom_params: parts.bloom.params_buffer(slot),
        exposure_state: parts.exposure.state_buffer(slot),
        ldr: parts.smaa.ldr_view(slot),
    };
    parts
        .color_scope
        .bind_resources(ctx, slot, &bindings)
        .or_fatal("颜色校验描述符集写失败，渲染链无法继续")?;
    Ok(Prepared::recorded(ColorScopeDraw::new(
        parts.color_scope_pipelines.handles(),
        parts.color_scope.set(slot),
        extent,
        frame_index as u32,
        ev,
        parts.color_scope.bins(slot).buffer(),
    )))
}
