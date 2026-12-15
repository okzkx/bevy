//! 阴影页（③）：cascade CSM 的总开关与取证入口。
//! `ShadowSettings` 目前只有 `enabled` 一个可写字段，档位/级联数在着色器常量与
//! `shadow_set`/`shadow_compact_set` 的 BRP 参数里，面板只给出开关与指向。
//!
//! 关 = 阴影剔除标记/命令/绘制/采样全链旁路，画面与无阴影基线逐字节一致。

use crate::render::{FrameTrace, SegmentId, ShadowSettings};

/// 阴影页的一次构建输入。
pub(in crate::overlay) struct ShadowPage<'a> {
    pub(in crate::overlay) shadow: &'a mut ShadowSettings,
    pub(in crate::overlay) trace: &'a FrameTrace,
}

impl ShadowPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self { shadow, trace } = self;
        let commands = trace.status(SegmentId::ShadowCommands);
        let depth = trace.status(SegmentId::ShadowDepth);
        ui.horizontal(|ui| {
            ui.strong("本帧状态");
            ui.monospace(format!(
                "命令 {} / depth {}",
                commands.state.label(),
                depth.state.label()
            ));
        });
        ui.separator();
        ui.checkbox(&mut shadow.enabled, "阴影（cascade CSM）");
        ui.small("关 = ② 不组阴影命令、③ 不录 depth pass，合成不采样阴影。");
        ui.checkbox(&mut shadow.force_update, "强制每帧更新（性能测试）");
        ui.small("开 = 绕过静态跳过与远级联缓存分帧，用于实测全量重绘成本。");
        ui.separator();
        ui.strong("BRP 通道");
        ui.monospace("ash_renderer/shadow_set / shadow_compact_set / shadow_stats");
        ui.small("级联档位与贴图分辨率由 BRP 改；面板不复制这些参数，避免两处默认值漂移。");
    }
}
