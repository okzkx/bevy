//! 物理天空页：大气三介质（瑞利/米氏/臭氧）、地面反照率、太阳圆盘与亮度倍数，
//! 控件就地写 [`SkySettings`]，滑杆边界全取自 [`SKY_PARAM_RANGES`] 唯一真源。
//!
//! 显示单位：散射/吸收系数按 ×1e-6 /m 显示、写回时还原；臭氧层高度按 km 格式化并配对
//! `custom_parser` 反向换算为米，避免手输 km 数值被误当作米写入。

use std::ops::RangeInclusive;

use crate::render::{SkySettings, SKY_PARAM_RANGES};

/// 天空页的一次构建输入（控件就地写资源）。
pub(in crate::overlay) struct SkyPage<'a> {
    pub(in crate::overlay) sky: &'a mut SkySettings,
}

impl SkyPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self { sky } = self;
        let r = &SKY_PARAM_RANGES;
        ui.checkbox(&mut sky.enabled, "天空（sky_enabled）");
        ui.monospace("BRP: ash_renderer/sky_set / sky_stats");
        ui.add(
            egui::Slider::new(&mut sky.intensity, r.intensity_ui.clone())
                .text("亮度倍数")
                .fixed_decimals(2),
        );
        ui.separator();

        ui.strong("大气 · 瑞利（空气分子）");
        scaled_slider(
            ui,
            "R（×1e-6 /m）",
            &mut sky.rayleigh_scattering[0],
            1e6,
            r.rayleigh_scaled_ui.clone(),
        );
        scaled_slider(
            ui,
            "G（×1e-6 /m）",
            &mut sky.rayleigh_scattering[1],
            1e6,
            r.rayleigh_scaled_ui.clone(),
        );
        scaled_slider(
            ui,
            "B（×1e-6 /m）",
            &mut sky.rayleigh_scattering[2],
            1e6,
            r.rayleigh_scaled_ui.clone(),
        );
        ui.add(
            egui::Slider::new(
                &mut sky.rayleigh_scale_height,
                r.rayleigh_scale_height_ui.clone(),
            )
            .text("标高（m）")
            .fixed_decimals(0),
        );
        ui.separator();

        ui.strong("大气 · 米氏（气溶胶）");
        scaled_slider(
            ui,
            "散射（×1e-6 /m）",
            &mut sky.mie_scattering,
            1e6,
            r.mie_scaled_ui.clone(),
        );
        ui.add(
            egui::Slider::new(&mut sky.mie_scale_height, r.mie_scale_height_ui.clone())
                .text("标高（m）")
                .fixed_decimals(0),
        );
        ui.add(
            egui::Slider::new(&mut sky.mie_anisotropy, r.mie_anisotropy_ui.clone())
                .text("各向异性 g")
                .fixed_decimals(2),
        );
        ui.separator();

        ui.strong("大气 · 臭氧（吸收）");
        scaled_slider(
            ui,
            "R（×1e-6 /m）",
            &mut sky.ozone_absorption[0],
            1e6,
            r.ozone_scaled_ui.clone(),
        );
        scaled_slider(
            ui,
            "G（×1e-6 /m）",
            &mut sky.ozone_absorption[1],
            1e6,
            r.ozone_scaled_ui.clone(),
        );
        scaled_slider(
            ui,
            "B（×1e-6 /m）",
            &mut sky.ozone_absorption[2],
            1e6,
            r.ozone_scaled_ui.clone(),
        );
        ui.add(
            egui::Slider::new(&mut sky.ozone_center, r.ozone_center_ui.clone())
                .text("中心高（km）")
                .custom_formatter(|v, _| format!("{:.1}", v / 1000.0))
                .custom_parser(parse_km_to_meters),
        );
        ui.add(
            egui::Slider::new(&mut sky.ozone_width, r.ozone_width_ui.clone())
                .text("全宽（km）")
                .custom_formatter(|v, _| format!("{:.1}", v / 1000.0))
                .custom_parser(parse_km_to_meters),
        );
        ui.separator();

        ui.strong("行星");
        ui.add(
            egui::Slider::new(&mut sky.atmosphere_height, r.atmosphere_height_ui.clone())
                .text("大气壳厚（m）")
                .fixed_decimals(0),
        );
        ui.horizontal(|ui| {
            ui.label("地面反照率");
            ui.color_edit_button_rgb(&mut sky.ground_albedo);
        });
        ui.separator();

        ui.strong("太阳");
        let mut deg = sky.sun_radius.to_degrees();
        if ui
            .add(
                egui::Slider::new(&mut deg, r.sun_radius_deg_ui.clone())
                    .text("圆盘半径")
                    .suffix("°")
                    .fixed_decimals(2),
            )
            .changed()
        {
            sky.sun_radius = deg.to_radians();
        }
        ui.add(
            egui::Slider::new(&mut sky.sun_gain, r.sun_gain_ui.clone())
                .text("圆盘增益")
                .fixed_decimals(2),
        );
    }
}

/// 将用户输入的公里字符串解析为米（与 `v / 1000.0` 格式化器严格互逆）。
fn parse_km_to_meters(text: &str) -> Option<f64> {
    let km = text.trim().trim_end_matches("km").trim().parse::<f64>().ok()?;
    km.is_finite().then_some(km * 1000.0)
}

fn scaled_slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    scale: f32,
    range: RangeInclusive<f32>,
) {
    let mut shown = *value * scale;
    if ui
        .add(
            egui::Slider::new(&mut shown, range)
                .text(label)
                .fixed_decimals(2),
        )
        .changed()
    {
        *value = shown / scale;
    }
}

#[cfg(test)]
mod tests {
    use super::parse_km_to_meters;

    #[test]
    fn km_parser_round_trips_meters() {
        assert_eq!(parse_km_to_meters("30.0"), Some(30_000.0));
        assert_eq!(parse_km_to_meters(" 20.5 km "), Some(20_500.0));
        assert_eq!(parse_km_to_meters("NaN"), None);
    }
}
