//! 后处理页：Bloom / tonemap / SMAA 的开关与参数（全部滑杆边界取自 [`POST_PARAM_RANGES`]，
//! tonemap 曲线控件与颜色校验页共用 [`super::color::show_tonemap_controls`]）。

use crate::render::{BloomSettings, SmaaSettings, POST_PARAM_RANGES};

use super::color::show_tonemap_controls;

/// 后处理页的一次构建输入。
pub(in crate::overlay) struct PostPage<'a> {
    pub(in crate::overlay) bloom: &'a mut BloomSettings,
    pub(in crate::overlay) smaa: &'a mut SmaaSettings,
}

impl PostPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self { bloom, smaa } = self;
        ui.strong("Bloom（⑦）");
        ui.checkbox(&mut bloom.enabled, "Bloom");
        if bloom.enabled {
            ui.add(
                egui::Slider::new(&mut bloom.strength, POST_PARAM_RANGES.bloom_strength_ui.clone())
                    .text("强度")
                    .fixed_decimals(3),
            );
        }
        ui.separator();
        ui.strong("tonemap（⑧）");
        show_tonemap_controls(ui, bloom, "ACES tone mapping");
        ui.separator();
        ui.strong("SMAA（⑧）");
        ui.checkbox(&mut smaa.enabled, "SMAA 抗锯齿");
        ui.monospace("BRP: ash_renderer/bloom_set / smaa_set");
    }
}
