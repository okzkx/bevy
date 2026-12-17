//! 资产加载指示弹窗：右下角纯显示小弹窗——进场与贴图高清化期间显示旋转菊花
//!（egui `Spinner`）+ 分阶段大白话进度，全部就绪冷却后自动隐藏。
//!
//! 判据（latch 制）：[`LoadActivity`] 启动即置位；完成判据 = 所有进场根已展开
//! ∧ 流式场景构建队列清空 ∧ pending 清零 ∧ 后台贴图流送在途清零 ∧ 上传票据在飞清零，
//! 且稳态持续 [`SETTLE_FRAMES`] 帧。运行期新进场或流送升降级会重新亮起。

use ash_macros::system;
use bevy::prelude::*;

use crate::render::{take_buffer_alloc_summary, OverlayGpu, Uploader};
use crate::scene::{AssetReadiness, MipStreamingStats, StreamingLoadProgress};

/// 完成判据的稳态确认窗（帧）：全部队列清零后持续满足的帧数——加载末期逐行到货不闪窗。
const SETTLE_FRAMES: u32 = 30;

/// 加载活跃 latch：Startup 置位，完成判据冷却后清零；overlay 弹窗与节拍触发源的读数口。
#[derive(Resource)]
pub(in crate::overlay) struct LoadActivity {
    /// 菊花显示中（true = 加载活跃）。
    pub(in crate::overlay) active: bool,
    /// 当前展示在右下角弹窗里的实时大白话进度文本。
    pub(in crate::overlay) status_text: String,
    /// 完成判据已连续满足的帧数（冷却计步）。
    settled_frames: u32,
}

impl Default for LoadActivity {
    fn default() -> Self {
        Self {
            active: true,
            status_text: "加载资产中…".to_string(),
            settled_frames: 0,
        }
    }
}

/// 加载活跃判据 tick（Update，先于 egui pass）：同步流式进场、贴图高清化与上传票据状态。
#[system]
pub(in crate::overlay) fn load_activity_tick(
    mut activity: ResMut<LoadActivity>,
    readiness: Res<AssetReadiness>,
    stream_progress: Option<Res<StreamingLoadProgress>>,
    mip_stats: Option<Res<MipStreamingStats>>,
    uploader: Option<Res<Uploader>>,
    mut overlay_gpu: Option<ResMut<OverlayGpu>>,
    unexpanded_roots: Query<(), (With<WorldAssetRoot>, Without<Children>)>,
) {
    let pending_meshes = readiness.stats.pending_meshes;
    let pending_images = readiness.stats.pending_images;
    let pending = pending_meshes + pending_images;
    let stream_active = stream_progress.as_deref().is_some_and(|p| p.active);
    let bcn_in_flight = mip_stats.as_deref().map_or(0, |m| m.in_flight_bcn_jobs);
    let tickets_idle = uploader.as_deref().is_none_or(|up| {
        up.completed_ticket()
            .is_ok_and(|done| up.last_issued_ticket() <= done)
    });
    let expanding = !unexpanded_roots.is_empty();
    let busy = expanding || stream_active || pending > 0 || bcn_in_flight > 0 || !tickets_idle;

    activity.status_text = format_load_popup_text(
        stream_progress.as_deref(),
        mip_stats.as_deref(),
        pending_meshes,
        pending_images,
        expanding,
    );

    if activity.active {
        if !busy {
            activity.settled_frames += 1;
            if activity.settled_frames >= SETTLE_FRAMES {
                activity.active = false;
                info!("[load] 资产加载完成：进场根全展开 ∧ 流式与高清化清零 ∧ 票据在飞清零——弹窗冷却隐藏");
                if let Some((count, bytes, detail)) = take_buffer_alloc_summary() {
                    info!(
                        "[asset] GPU 缓冲分配汇总：共 {count} 份（{:.2} MiB）：{detail}",
                        bytes as f64 / (1024.0 * 1024.0),
                    );
                }
                if let Some((gens, [w, h], drains, destroyed)) = overlay_gpu
                    .as_deref_mut()
                    .and_then(OverlayGpu::take_load_summary)
                {
                    info!(
                        "[ui] 图集换代汇总：本次加载 {gens} 代（终态 {w}×{h}），graveyard 排空 {drains} 次（销毁 {destroyed} 张旧代）",
                    );
                }
            }
        } else {
            activity.settled_frames = 0;
        }
    } else if busy {
        activity.active = true;
        activity.settled_frames = 0;
        info!(
            "资产加载弹窗重新亮起（expanding {expanding} / stream {stream_active} / pending {pending} / bcn {bcn_in_flight}）"
        );
    }
}

/// 根据流式进场与 Mipmap 流送实时进度组装大白话状态文本。
#[must_use]
fn format_load_popup_text(
    stream: Option<&StreamingLoadProgress>,
    mip: Option<&MipStreamingStats>,
    pending_meshes: usize,
    pending_images: usize,
    expanding: bool,
) -> String {
    if let Some(p) = stream
        && p.loader_mode == "stream"
        && (p.active || pending_meshes > 0 || pending_images > 0)
    {
        let (tail, full) = mip.map_or((0, 0), |m| (m.tail_only_images, m.full_res_images));
        return format!(
            "流式进场（骨架 {:.0}ms）：网格 {}/{} · 贴图低清 {} / 高清 {}（共 {}）",
            p.skeleton_ms, p.meshes_ready, p.meshes_total, tail, full, p.images_total
        );
    }
    if let Some(m) = mip
        && m.in_flight_bcn_jobs > 0
    {
        return format!(
            "贴图高清化中：高清 {} / 低清 {}（后台在途 {}）",
            m.full_res_images, m.tail_only_images, m.in_flight_bcn_jobs
        );
    }
    if !expanding && (pending_meshes > 0 || pending_images > 0) {
        return format!("加载资产中…（待就绪 网格 {pending_meshes} / 贴图 {pending_images}）");
    }
    "加载资产中…".to_string()
}

/// 加载弹窗：画在 `Order::Background` 层——不拦相机控制与面板交互。
pub(in crate::overlay) struct AssetLoadPopup<'a> {
    pub(in crate::overlay) ctx: &'a egui::Context,
    pub(in crate::overlay) text: &'a str,
}

impl AssetLoadPopup<'_> {
    pub(in crate::overlay) fn show(&self) {
        egui::Area::new(egui::Id::new("asset_load_popup"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -16.0]) // 距右下角 16pt
            .order(egui::Order::Background)
            .show(self.ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(16.0));
                        ui.label(self.text);
                    });
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_text_reflects_streaming_mip_and_legacy_stages() {
        let stream = StreamingLoadProgress {
            active: true,
            loader_mode: "stream",
            skeleton_ms: 72.4,
            meshes_ready: 1200,
            meshes_total: 7159,
            images_total: 358,
            ..Default::default()
        };
        let mip = MipStreamingStats {
            tail_only_images: 180,
            full_res_images: 42,
            in_flight_bcn_jobs: 12,
            ..Default::default()
        };
        let t1 = format_load_popup_text(Some(&stream), Some(&mip), 10, 20, false);
        assert!(t1.contains("骨架 72ms"));
        assert!(t1.contains("1200/7159"));
        assert!(t1.contains("低清 180 / 高清 42"));

        let settled_stream = StreamingLoadProgress {
            active: false,
            ..stream
        };
        let t2 = format_load_popup_text(Some(&settled_stream), Some(&mip), 0, 0, false);
        assert!(t2.contains("贴图高清化中"));
        assert!(t2.contains("高清 42 / 低清 180"));

        let t3 = format_load_popup_text(None, None, 0, 0, true);
        assert_eq!(t3, "加载资产中…");
    }
}
