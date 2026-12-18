//! 可见性链单帧备料调度器：收拢视锥剔除 / Hi-Z 遮挡 / GPU LOD / indirect 组装的
//! 门控裁决与 push 打包；异步诊断镜像采样与槽位缓存独立在 [`super::diag_sampler`]。

use bevy::log::info;
use bevy::math::{Mat4, Quat, Vec3};

use ash_render_core::error::Result;
use ash_common::error_syntax::OnceLog;
use ash_render_core::resident::tables::instance_table::{INDIRECT_COMMAND_SIZE, MAX_LOD_LEVELS};
use ash_render_core::stats::prepared::{Prepared, SegmentOutcome};

use super::super::config::{
    frustum_planes, CullSettings, LodSettings, OcclusionGate, OcclusionSettings, OcclusionVerdict,
};
use super::super::resources::HizPyramid;
use super::diag_sampler::{
    sample_visibility_diagnostics, DiagSampleRequest, VisibilityDiagReader,
};
use super::{
    CullDraw, CullPass, IndirectDraw, IndirectPass, LodDraw, LodPass, OcclusionDraw, OcclusionPass,
};

pub(crate) use super::diag_sampler::VisibilitySlotCache;
pub use super::diag_sampler::{SlotVisibilityDiag, VisibilityDiagnosticsMut};

/// 可见性链单帧备料只读输入（驱动层从 ECS / 账本提取后喂入 [`super::super::VisibilityGpu::prepare`]）。
pub struct VisibilityPrepareInput<'a> {
    pub slot: usize,
    /// 对象表已用槽上界（dispatch 线程数与标记环有效长度）。
    pub bound: u32,
    pub view_proj: Mat4,
    pub screen: [f32; 2],
    /// 相机世界位姿（供 [`OcclusionGate`] 做相对两帧前的跳变判定；缺相机 = `None`）。
    pub camera_pose: Option<(Vec3, Quat)>,
    /// 本帧在场可绘实例槽号（诊断计数口径，`indirect_count = live.len()`）。
    pub live: &'a [u32],
    /// 账本走访总行数（仅进 `IndirectStats` 计量）。
    pub walk_rows: usize,
    /// 暂缓行数（仅进 `IndirectStats` 计量）。
    pub pending_rows: usize,
    pub cull: CullSettings,
    pub occlusion: OcclusionSettings,
    pub lod: LodSettings,
}

/// 可见性链单帧备料产出：四条 compute 录制束 + 四项自报追踪 + 诊断回读门控标志。
pub struct VisibilityPrepared {
    pub frustum_cull: Prepared<CullDraw>,
    pub occlusion: Prepared<OcclusionDraw>,
    pub lod: Prepared<LodDraw>,
    pub indirect: Prepared<IndirectDraw>,
    /// 在场行可见计数（面板关闭或未就绪时为在场行数上界）。
    pub visible_among_live: u32,
    /// 本帧录制阶段是否需要把 b3/b6/b8 拷入异步诊断 Readback 缓冲。
    pub want_diag_copy: bool,
}

/// 可见性链一次性里程碑日志状态（归 [`super::super::VisibilityGpu`] 持有）。
#[derive(Default)]
pub(crate) struct VisibilityOnceLogs {
    pub(crate) cull_first: OnceLog,
    pub(crate) occlusion_first: OnceLog,
    pub(crate) lod_first: OnceLog,
    pub(crate) indirect_first: OnceLog,
}

/// `prepare_visibility_passes` 的管线与状态借用束。
pub(crate) struct VisibilityPassesCtx<'a> {
    pub(crate) cull_pass: &'a CullPass,
    pub(crate) occlusion_pass: &'a OcclusionPass,
    pub(crate) lod_pass: &'a LodPass,
    pub(crate) indirect_pass: &'a IndirectPass,
    pub(crate) hiz: &'a HizPyramid,
    pub(crate) occlusion_gate: &'a mut OcclusionGate,
    pub(crate) logs: &'a mut VisibilityOnceLogs,
    pub(crate) slot_cache: &'a mut VisibilitySlotCache,
}

/// 组装本帧视锥/遮挡/LOD/indirect 录制束与追踪结果，并按需刷新诊断账面。
pub(crate) fn prepare_visibility_passes(
    ctx: VisibilityPassesCtx<'_>,
    input: &VisibilityPrepareInput<'_>,
    reader: &mut impl VisibilityDiagReader,
    diags: &mut VisibilityDiagnosticsMut<'_>,
) -> Result<VisibilityPrepared> {
    let VisibilityPassesCtx {
        cull_pass,
        occlusion_pass,
        lod_pass,
        indirect_pass,
        hiz,
        occlusion_gate,
        logs,
        slot_cache,
    } = ctx;
    let bound = input.bound;

    // 1. 视锥剔除（主视图 marks + 清零 gap_marks；关或空场不 dispatch）
    let cull_draw = (bound > 0 && input.cull.enabled).then(|| {
        logs.cull_first.log(|| {
            info!(
                "视锥剔除 dispatch 首跑：bound {bound}，组 {}，平面随 112B push 进 compute",
                bound.div_ceil(64),
            )
        });
        cull_pass.draw(&frustum_planes(&input.view_proj), bound, true)
    });
    let cull_outcome = SegmentOutcome::gate(
        input.cull.enabled,
        "CullSettings.enabled=false（GPU 填全可见）",
        cull_draw.is_some(),
        "空场（0 个对象）",
    );

    // 2. Hi-Z 遮挡剔除（统一裁决 OcclusionVerdict；相机位姿每帧推入以保持两帧历史连续）
    let camera_jumped = occlusion_gate.push(input.camera_pose);
    let occ_verdict = OcclusionVerdict::judge(
        input.occlusion.enabled,
        input.cull.enabled,
        bound,
        hiz.ready(),
        camera_jumped,
    );
    let occ_draw = match occ_verdict {
        OcclusionVerdict::Dispatch => {
            logs.occlusion_first.log(|| {
                info!(
                    "Hi-Z 遮挡测试 dispatch 首跑（复用视锥 compute 链）：bound {bound}，\
                     组 {}，金字塔 {} 级（80B push：view_proj+screen+bound；b3=视锥∧遮挡，b6 遮挡独立标记）",
                    bound.div_ceil(64),
                    hiz.levels(),
                )
            });
            Some(occlusion_pass.draw(
                &input.view_proj,
                input.screen,
                bound,
                hiz.occlusion_set(input.slot),
            ))
        }
        OcclusionVerdict::Skip(_) => None,
    };

    // 3. GPU LOD 选档（关 = GPU 填 0 最细档；空场跳过）
    let lod_draw = (bound > 0 && input.lod.enabled).then(|| {
        logs.lod_first.log(|| {
            info!(
                "GPU LOD 选档 dispatch 首跑（复用视锥 compute 链）：bound {bound}，\
                 组 {}，{MAX_LOD_LEVELS} 档（96B push：view_proj+screen+bound+threshold+hysteresis；\
                 b7 变体表按档直址，b8 档位环 = 迟滞状态）",
                bound.div_ceil(64),
            )
        });
        lod_pass.draw(
            &input.view_proj,
            input.screen,
            bound,
            input.lod.threshold_px,
            input.lod.hysteresis,
        )
    });
    let lod_outcome = SegmentOutcome::gate(
        input.lod.enabled,
        "LodSettings.enabled=false（GPU 填最细档）",
        lod_draw.is_some(),
        "空场（0 个对象）",
    );

    // 4. Indirect 命令组装（在场行数 = GPU 命令条数；空场跳过）
    let indirect_count = input.live.len() as u32;
    let indirect_draw = if indirect_count > 0 {
        logs.indirect_first.log(|| {
            info!(
                "indirect 提交首跑：在场行 {indirect_count}，命令环 {}B/条，\
                 图形侧一次 cmd_draw_indexed_indirect（图形 push range 归零，firstInstance 携带槽号）",
                INDIRECT_COMMAND_SIZE,
            )
        });
        Some(indirect_pass.draw(indirect_count)?)
    } else {
        None
    };
    let indirect_outcome = SegmentOutcome::from_active(indirect_draw.is_some(), "空场（0 个对象）");

    // 5. 按需诊断采样（受 panel_active 与各 pass 真实 dispatch 门控）
    let sampled = sample_visibility_diagnostics(
        &DiagSampleRequest {
            slot: input.slot,
            bound,
            live: input.live,
            walk_rows: input.walk_rows,
            pending_rows: input.pending_rows,
            cull_enabled: input.cull.enabled,
            cull_dispatched: cull_draw.is_some(),
            occ_enabled: input.occlusion.enabled,
            occ_verdict,
            lod_enabled: input.lod.enabled,
            lod_dispatched: lod_draw.is_some(),
        },
        reader,
        diags,
        Some(slot_cache),
    )?;

    Ok(VisibilityPrepared {
        frustum_cull: Prepared {
            draw: cull_draw,
            outcome: cull_outcome,
        },
        occlusion: Prepared {
            draw: occ_draw,
            outcome: occ_verdict.trace_outcome(),
        },
        lod: Prepared {
            draw: lod_draw,
            outcome: lod_outcome,
        },
        indirect: Prepared {
            draw: indirect_draw,
            outcome: indirect_outcome,
        },
        visible_among_live: sampled.visible_among_live,
        want_diag_copy: sampled.want_diag_copy,
    })
}
