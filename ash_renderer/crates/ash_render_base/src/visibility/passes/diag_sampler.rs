//! 可见性链异步诊断采样器：在面板打开且本槽已有异步回读镜像时按需统计视锥/遮挡/LOD 读数，
//! 面板关闭或跳帧路径严格零 GPU→CPU 拷出、零 CPU 扫描。

use ash_render_core::error::Result;
use ash_render_core::resident::tables::instance_table::{InstanceTable, MAX_LOD_LEVELS};

use super::super::config::{
    CullDiagnostics, IndirectStats, LodDiagnostics, OcclusionDiagnostics, OcclusionVerdict,
};

/// 可见性链单帧诊断账面写入口（全部只做计量，绝不回灌绘制决策）。
pub struct VisibilityDiagnosticsMut<'a> {
    pub cull: &'a mut CullDiagnostics,
    pub occlusion: &'a mut OcclusionDiagnostics,
    pub lod: &'a mut LodDiagnostics,
    pub indirect: &'a mut IndirectStats,
}

/// 按对象槽查询的两帧前异步可见性诊断快照（仅供面板只读展示，绝不回灌绘制决策）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotVisibilityDiag {
    pub frustum_visible: Option<bool>,
    pub hiz_visible: Option<bool>,
    pub lod_level: Option<u32>,
}

/// 面板打开时缓存的最近一份异步可见性槽数组（关闭面板自动清空，零常驻开销）。
#[derive(Default)]
pub(crate) struct VisibilitySlotCache {
    marks: Vec<u32>,
    occ_marks: Vec<u32>,
    lod_levels: Vec<u32>,
}

impl VisibilitySlotCache {
    pub(crate) fn clear(&mut self) {
        self.marks.clear();
        self.occ_marks.clear();
        self.lod_levels.clear();
    }

    #[must_use]
    pub(crate) fn get(&self, slot: u32) -> SlotVisibilityDiag {
        let i = slot as usize;
        SlotVisibilityDiag {
            frustum_visible: self.marks.get(i).map(|&v| v != 0),
            hiz_visible: self.occ_marks.get(i).map(|&v| v != 0),
            lod_level: self
                .lod_levels
                .get(i)
                .map(|&v| v.min(MAX_LOD_LEVELS - 1)),
        }
    }
}

/// 异步诊断镜像读回抽象：生产路径由 [`InstanceTable`] 实现，单测可注入计数桩验证
/// "面板关闭零回读"与"跳帧路径绝不回读"不变量。
pub(crate) trait VisibilityDiagReader {
    fn has_snapshot(&self, slot: usize) -> bool;
    fn read_marks(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>>;
    fn read_occ_marks(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>>;
    fn read_lod_levels(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>>;
}

impl VisibilityDiagReader for InstanceTable {
    fn has_snapshot(&self, slot: usize) -> bool {
        self.has_diag_snapshot(slot)
    }

    fn read_marks(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>> {
        self.read_diag_marks(slot, bound)
    }

    fn read_occ_marks(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>> {
        self.read_diag_occ_marks(slot, bound)
    }

    fn read_lod_levels(&mut self, slot: usize, bound: u32) -> Result<Vec<u32>> {
        self.read_diag_lod_levels(slot, bound)
    }
}

/// 统计在场行中标记值为 1 的行数（剔除/遮挡诊断读数）。
#[must_use]
fn count_marked(marks: &[u32], live: &[u32]) -> u32 {
    live.iter()
        .filter(|&&slot| marks.get(slot as usize) == Some(&1))
        .count() as u32
}

/// 统计在场行各 LOD 档位分布（超界档位钳位到最粗档）。
#[must_use]
fn count_lod_levels(levels: &[u32], live: &[u32]) -> [u32; MAX_LOD_LEVELS as usize] {
    let mut counts = [0u32; MAX_LOD_LEVELS as usize];
    for &slot in live {
        let Some(&level) = levels.get(slot as usize) else {
            continue;
        };
        let index = (level as usize).min(counts.len() - 1);
        counts[index] += 1;
    }
    counts
}

/// 按需诊断采样输入：决定哪些标记环真正需要 CPU 侧读回。
pub(super) struct DiagSampleRequest<'a> {
    pub(super) slot: usize,
    pub(super) bound: u32,
    pub(super) live: &'a [u32],
    pub(super) walk_rows: usize,
    pub(super) pending_rows: usize,
    pub(super) cull_enabled: bool,
    pub(super) cull_dispatched: bool,
    pub(super) occ_enabled: bool,
    pub(super) occ_verdict: OcclusionVerdict,
    pub(super) lod_enabled: bool,
    pub(super) lod_dispatched: bool,
}

/// 按需诊断采样结果（供 `VisibilityGpu::prepare` 与单元测试共用）。
pub(super) struct DiagSampleOutcome {
    pub(super) visible_among_live: u32,
    pub(super) want_diag_copy: bool,
}

/// 按需刷新四张可见性诊断账面：
/// - 面板关闭、跳帧路径、空场或本槽尚无镜像时绝不触发任何读回；
/// - 仅在面板打开且本帧至少有一条可见性 compute 真正 dispatch 时请求 GPU 异步拷出。
pub(super) fn sample_visibility_diagnostics(
    req: &DiagSampleRequest<'_>,
    reader: &mut impl VisibilityDiagReader,
    diags: &mut VisibilityDiagnosticsMut<'_>,
    slot_cache: Option<&mut VisibilitySlotCache>,
) -> Result<DiagSampleOutcome> {
    let live_len = req.live.len() as u32;
    let panel_active = diags.cull.effective_panel_active();
    let occ_dispatched = matches!(req.occ_verdict, OcclusionVerdict::Dispatch);
    let snapshot_ready = panel_active && req.bound > 0 && reader.has_snapshot(req.slot);

    let mut cached_marks: Option<Vec<u32>> = None;
    let (visible, live_sampled) = if req.bound == 0 {
        (0, false)
    } else if req.cull_dispatched && snapshot_ready {
        let marks = reader.read_marks(req.slot, req.bound)?;
        let count = count_marked(&marks, req.live);
        cached_marks = Some(marks);
        (count, true)
    } else {
        (live_len, false)
    };
    diags.cull.enabled = req.cull_enabled;
    diags.cull.bound = req.bound;
    diags.cull.marks_frame = req.slot;
    diags.cull.rows_compared = req.live.len();
    diags.cull.visible_count = visible;
    diags.cull.live_sampled = live_sampled;

    let mut cached_occ: Option<Vec<u32>> = None;
    let occ_visible = if req.bound == 0 {
        0
    } else if occ_dispatched && snapshot_ready {
        let occ_marks = reader.read_occ_marks(req.slot, req.bound)?;
        let count = count_marked(&occ_marks, req.live);
        cached_occ = Some(occ_marks);
        count
    } else {
        live_len
    };
    diags.occlusion.enabled = req.occ_enabled;
    diags.occlusion.dispatched = occ_dispatched;
    diags.occlusion.fallback = req.occ_verdict.fallback();
    diags.occlusion.bound = req.bound;
    diags.occlusion.marks_frame = req.slot;
    diags.occlusion.rows_compared = req.live.len();
    diags.occlusion.occlusion_visible_count = occ_visible;

    let mut cached_lod: Option<Vec<u32>> = None;
    let level_counts = if req.bound == 0 {
        [0u32; MAX_LOD_LEVELS as usize]
    } else if req.lod_dispatched && snapshot_ready {
        let levels = reader.read_lod_levels(req.slot, req.bound)?;
        let counts = count_lod_levels(&levels, req.live);
        cached_lod = Some(levels);
        counts
    } else {
        let mut counts = [0u32; MAX_LOD_LEVELS as usize];
        counts[0] = live_len;
        counts
    };
    diags.lod.enabled = req.lod_enabled;
    diags.lod.dispatched = req.lod_dispatched;
    diags.lod.bound = req.bound;
    diags.lod.level_counts = level_counts;
    diags.lod.rows_compared = req.live.len();
    diags.lod.marks_frame = req.slot;

    if let Some(cache) = slot_cache {
        if !panel_active {
            cache.clear();
        } else if snapshot_ready {
            cache.marks = cached_marks.unwrap_or_default();
            cache.occ_marks = cached_occ.unwrap_or_default();
            cache.lod_levels = cached_lod.unwrap_or_default();
        }
    }

    diags.indirect.draw_calls_recorded = u32::from(live_len > 0);
    diags.indirect.command_count = live_len;
    diags.indirect.zero_instance_count = live_len.saturating_sub(visible);
    diags.indirect.walk_rows = req.walk_rows;
    diags.indirect.pending_rows = req.pending_rows;

    let any_dispatched = req.cull_dispatched || occ_dispatched || req.lod_dispatched;
    Ok(DiagSampleOutcome {
        visible_among_live: visible,
        want_diag_copy: panel_active && req.bound > 0 && any_dispatched,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visibility::config::OcclusionFallback;

    struct CountingReader {
        has_snapshot: bool,
        marks: Vec<u32>,
        occ_marks: Vec<u32>,
        lod_levels: Vec<u32>,
        marks_reads: usize,
        occ_reads: usize,
        lod_reads: usize,
    }

    impl CountingReader {
        fn total_reads(&self) -> usize {
            self.marks_reads + self.occ_reads + self.lod_reads
        }
    }

    impl VisibilityDiagReader for CountingReader {
        fn has_snapshot(&self, _slot: usize) -> bool {
            self.has_snapshot
        }

        fn read_marks(&mut self, _slot: usize, _bound: u32) -> Result<Vec<u32>> {
            self.marks_reads += 1;
            Ok(self.marks.clone())
        }

        fn read_occ_marks(&mut self, _slot: usize, _bound: u32) -> Result<Vec<u32>> {
            self.occ_reads += 1;
            Ok(self.occ_marks.clone())
        }

        fn read_lod_levels(&mut self, _slot: usize, _bound: u32) -> Result<Vec<u32>> {
            self.lod_reads += 1;
            Ok(self.lod_levels.clone())
        }
    }

    fn default_diags(
        panel_active: bool,
    ) -> (
        CullDiagnostics,
        OcclusionDiagnostics,
        LodDiagnostics,
        IndirectStats,
    ) {
        (
            CullDiagnostics {
                panel_active,
                ..Default::default()
            },
            OcclusionDiagnostics::default(),
            LodDiagnostics::default(),
            IndirectStats::default(),
        )
    }

    #[test]
    fn panel_closed_performs_zero_readbacks_and_skips_diag_copy() {
        let mut reader = CountingReader {
            has_snapshot: true,
            marks: vec![1, 0, 1, 0],
            occ_marks: vec![1, 1, 0, 0],
            lod_levels: vec![0, 1, 2, 3],
            marks_reads: 0,
            occ_reads: 0,
            lod_reads: 0,
        };
        let (mut cull, mut occ, mut lod, mut indirect) = default_diags(false);
        let live = [0u32, 1, 2, 3];
        let mut diags = VisibilityDiagnosticsMut {
            cull: &mut cull,
            occlusion: &mut occ,
            lod: &mut lod,
            indirect: &mut indirect,
        };
        let out = sample_visibility_diagnostics(
            &DiagSampleRequest {
                slot: 1,
                bound: 4,
                live: &live,
                walk_rows: 5,
                pending_rows: 1,
                cull_enabled: true,
                cull_dispatched: true,
                occ_enabled: true,
                occ_verdict: OcclusionVerdict::Dispatch,
                lod_enabled: true,
                lod_dispatched: true,
            },
            &mut reader,
            &mut diags,
            None,
        )
        .unwrap();

        assert_eq!(reader.total_reads(), 0, "面板关闭时不得触发任何 CPU 回读");
        assert!(!out.want_diag_copy, "面板关闭时不得请求 GPU 异步拷出");
        assert_eq!(out.visible_among_live, 4);
        assert!(!cull.live_sampled);
        assert_eq!(indirect.command_count, 4);
        assert_eq!(indirect.zero_instance_count, 0);
        assert_eq!(indirect.walk_rows, 5);
        assert_eq!(indirect.pending_rows, 1);
    }

    #[test]
    fn skip_paths_perform_zero_readbacks_even_when_panel_active() {
        let mut reader = CountingReader {
            has_snapshot: true,
            marks: vec![0; 4],
            occ_marks: vec![0; 4],
            lod_levels: vec![3; 4],
            marks_reads: 0,
            occ_reads: 0,
            lod_reads: 0,
        };
        let (mut cull, mut occ, mut lod, mut indirect) = default_diags(true);
        let live = [0u32, 2, 3];
        let mut diags = VisibilityDiagnosticsMut {
            cull: &mut cull,
            occlusion: &mut occ,
            lod: &mut lod,
            indirect: &mut indirect,
        };
        let out = sample_visibility_diagnostics(
            &DiagSampleRequest {
                slot: 0,
                bound: 4,
                live: &live,
                walk_rows: 3,
                pending_rows: 0,
                cull_enabled: false,
                cull_dispatched: false,
                occ_enabled: true,
                occ_verdict: OcclusionVerdict::Skip(Some(OcclusionFallback::CullOff)),
                lod_enabled: false,
                lod_dispatched: false,
            },
            &mut reader,
            &mut diags,
            None,
        )
        .unwrap();

        assert_eq!(reader.total_reads(), 0, "全跳帧路径即使面板打开也绝不读回");
        assert!(!out.want_diag_copy, "全跳帧路径不请求无意义的异步拷出");
        assert_eq!(cull.visible_count, 3);
        assert!(!cull.live_sampled);
        assert_eq!(occ.fallback, Some(OcclusionFallback::CullOff));
        assert_eq!(occ.occlusion_visible_count, 3);
        assert_eq!(lod.level_counts, [3, 0, 0, 0]);
    }

    #[test]
    fn panel_active_without_snapshot_waits_without_readback_and_requests_copy() {
        let mut reader = CountingReader {
            has_snapshot: false,
            marks: vec![1, 0, 0],
            occ_marks: vec![1, 0, 0],
            lod_levels: vec![2, 2, 2],
            marks_reads: 0,
            occ_reads: 0,
            lod_reads: 0,
        };
        let (mut cull, mut occ, mut lod, mut indirect) = default_diags(true);
        let live = [0u32, 1, 2];
        let mut diags = VisibilityDiagnosticsMut {
            cull: &mut cull,
            occlusion: &mut occ,
            lod: &mut lod,
            indirect: &mut indirect,
        };
        let out = sample_visibility_diagnostics(
            &DiagSampleRequest {
                slot: 0,
                bound: 3,
                live: &live,
                walk_rows: 3,
                pending_rows: 0,
                cull_enabled: true,
                cull_dispatched: true,
                occ_enabled: true,
                occ_verdict: OcclusionVerdict::Dispatch,
                lod_enabled: true,
                lod_dispatched: true,
            },
            &mut reader,
            &mut diags,
            None,
        )
        .unwrap();

        assert_eq!(reader.total_reads(), 0, "首开面板尚无有效镜像时跳过读取");
        assert!(out.want_diag_copy, "应立即开启本帧异步拷出供两帧后消费");
        assert!(!cull.live_sampled);
        assert_eq!(cull.visible_count, 3);
    }

    #[test]
    fn panel_active_with_snapshot_counts_exact_visibility_and_lod_levels() {
        let mut reader = CountingReader {
            has_snapshot: true,
            marks: vec![1, 0, 1, 0, 1],
            occ_marks: vec![1, 1, 0, 1, 1],
            lod_levels: vec![0, 1, 2, 99, 1],
            marks_reads: 0,
            occ_reads: 0,
            lod_reads: 0,
        };
        let (mut cull, mut occ, mut lod, mut indirect) = default_diags(true);
        let live = [0u32, 2, 3, 4];
        let mut diags = VisibilityDiagnosticsMut {
            cull: &mut cull,
            occlusion: &mut occ,
            lod: &mut lod,
            indirect: &mut indirect,
        };
        let mut cache = VisibilitySlotCache::default();
        let out = sample_visibility_diagnostics(
            &DiagSampleRequest {
                slot: 1,
                bound: 5,
                live: &live,
                walk_rows: 6,
                pending_rows: 2,
                cull_enabled: true,
                cull_dispatched: true,
                occ_enabled: true,
                occ_verdict: OcclusionVerdict::Dispatch,
                lod_enabled: true,
                lod_dispatched: true,
            },
            &mut reader,
            &mut diags,
            Some(&mut cache),
        )
        .unwrap();

        assert_eq!(reader.marks_reads, 1);
        assert_eq!(reader.occ_reads, 1);
        assert_eq!(reader.lod_reads, 1);
        assert!(out.want_diag_copy);
        assert_eq!(out.visible_among_live, 3);
        assert!(cull.live_sampled);
        assert_eq!(cull.visible_count, 3);
        assert_eq!(occ.occlusion_visible_count, 3);
        assert_eq!(lod.level_counts, [1, 1, 1, 1]);
        assert_eq!(indirect.command_count, 4);
        assert_eq!(indirect.zero_instance_count, 1);
        assert_eq!(
            cache.get(2),
            SlotVisibilityDiag {
                frustum_visible: Some(true),
                hiz_visible: Some(false),
                lod_level: Some(2),
            }
        );
        assert_eq!(
            cache.get(3),
            SlotVisibilityDiag {
                frustum_visible: Some(false),
                hiz_visible: Some(true),
                lod_level: Some(3),
            }
        );
    }

    #[test]
    fn partial_skip_only_reads_dispatched_rings() {
        let mut reader = CountingReader {
            has_snapshot: true,
            marks: vec![1, 0, 1],
            occ_marks: vec![0, 0, 0],
            lod_levels: vec![0, 2, 1],
            marks_reads: 0,
            occ_reads: 0,
            lod_reads: 0,
        };
        let (mut cull, mut occ, mut lod, mut indirect) = default_diags(true);
        let live = [0u32, 1, 2];
        let mut diags = VisibilityDiagnosticsMut {
            cull: &mut cull,
            occlusion: &mut occ,
            lod: &mut lod,
            indirect: &mut indirect,
        };
        let out = sample_visibility_diagnostics(
            &DiagSampleRequest {
                slot: 0,
                bound: 3,
                live: &live,
                walk_rows: 3,
                pending_rows: 0,
                cull_enabled: true,
                cull_dispatched: true,
                occ_enabled: true,
                occ_verdict: OcclusionVerdict::Skip(Some(OcclusionFallback::CameraJump)),
                lod_enabled: true,
                lod_dispatched: true,
            },
            &mut reader,
            &mut diags,
            None,
        )
        .unwrap();

        assert_eq!(reader.marks_reads, 1);
        assert_eq!(reader.occ_reads, 0, "遮挡跳帧时绝不回读 occ_marks");
        assert_eq!(reader.lod_reads, 1);
        assert!(out.want_diag_copy);
        assert_eq!(cull.visible_count, 2);
        assert_eq!(occ.occlusion_visible_count, 3);
        assert_eq!(occ.fallback, Some(OcclusionFallback::CameraJump));
    }
}
