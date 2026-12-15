//! 后处理页：Bloom / tonemap / SMAA 的开关与参数。
//! checkbox/滑杆直写 [`BloomSettings`]/[`SmaaSettings`] 资源，`draw_frame`
//! 每帧照资源组装 ⑦Bloom 与 ⑧tonemap/SMAA；BRP `bloom_set`/`smaa_set` 写同一份。
//!
//! 开关语义：
//! - Bloom 关 = 不录 ⑦ Bloom，⑧ 仍跑 tonemap/SMAA；
//! - tonemap 关 = composite 直出 HDR 线性值（不再套曲线）；
//! - SMAA 关 = 无边缘平滑，只保留邻域 mix。

use crate::render::post_config::TonemapCurve;
use crate::render::{BloomSettings, SmaaSettings};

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
                egui::Slider::new(&mut bloom.strength, 0.0..=0.25)
                    .text("强度")
                    .fixed_decimals(3),
            );
        }
        ui.separator();
        ui.strong("tonemap（⑧）");
        ui.checkbox(&mut bloom.tonemap, "ACES tone mapping");
        if bloom.tonemap {
            ui.horizontal(|ui| {
                ui.label("曲线");
                ui.radio_value(&mut bloom.curve, TonemapCurve::Narkowicz, "Narkowicz");
                ui.radio_value(&mut bloom.curve, TonemapCurve::FilamentAces, "Filament");
            });
            if bloom.curve == TonemapCurve::FilamentAces {
                ui.add(
                    egui::Slider::new(&mut bloom.gain, 0.5..=16.0)
                        .text("亮度增益")
                        .fixed_decimals(3),
                );
            }
        }
        ui.separator();
        ui.strong("SMAA（⑧）");
        ui.checkbox(&mut smaa.enabled, "SMAA 抗锯齿");
        ui.monospace("BRP: ash_renderer/bloom_set / smaa_set");
    }
}
