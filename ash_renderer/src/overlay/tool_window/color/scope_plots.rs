//! 颜色校验直方图与 CbCr 散布热力图绘制。

use bevy::math::ops::{ln, powf};

use crate::render::post_config::{ColorScopeDomain, ColorScopeSnapshot, COLOR_SCOPE_CBCR_EDGE};

const PLOT_HEIGHT: f32 = 84.0;
const AXIS_STRIP: f32 = 14.0;
pub(super) const CBCR_EDGE: f32 = 168.0;

const LUMA_COLOR: egui::Color32 = egui::Color32::from_rgb(222, 226, 232);
const R_COLOR: egui::Color32 = egui::Color32::from_rgb(236, 104, 104);
pub(super) const G_COLOR: egui::Color32 = egui::Color32::from_rgb(104, 208, 128);
const B_COLOR: egui::Color32 = egui::Color32::from_rgb(104, 152, 240);
pub(super) const WARN_COLOR: egui::Color32 = egui::Color32::from_rgb(230, 190, 90);
pub(super) const ERROR_COLOR: egui::Color32 = egui::Color32::from_rgb(230, 120, 120);

const LOG2_TICKS: &[(f32, &str)] = &[
    (0.0, "-16"),
    (1.0 / 3.0, "-8"),
    (2.0 / 3.0, "0"),
    (1.0, "+8"),
];
const UNIT_TICKS: &[(f32, &str)] = &[
    (0.0, "0"),
    (0.25, ".25"),
    (0.5, ".5"),
    (0.75, ".75"),
    (1.0, "1"),
];

/// 颜色页的跨帧状态（CbCr 热力图纹理按快照帧号换图）。
#[derive(Default, bevy::prelude::Resource)]
pub(in crate::overlay) struct ColorPageState {
    cbcr: Option<(u64, egui::TextureHandle)>,
}

impl ColorPageState {
    /// 快照帧号变化时重建 64×64 的 CbCr 热力图。
    pub(super) fn cbcr_texture<'a>(
        &'a mut self,
        ctx: &egui::Context,
        snapshot: &ColorScopeSnapshot,
    ) -> Option<&'a egui::TextureHandle> {
        let frame = snapshot.frame_index();
        if self.cbcr.as_ref().is_none_or(|(f, _)| *f != frame)
            && let Some(image) = build_cbcr_image(snapshot)
        {
            match &mut self.cbcr {
                Some((f, handle)) => {
                    *f = frame;
                    handle.set(image, egui::TextureOptions::NEAREST);
                }
                None => {
                    self.cbcr = Some((
                        frame,
                        ctx.load_texture("颜色校验 CbCr", image, egui::TextureOptions::NEAREST),
                    ));
                }
            }
        }
        self.cbcr.as_ref().map(|(_, handle)| handle)
    }
}

fn build_cbcr_image(snapshot: &ColorScopeSnapshot) -> Option<egui::ColorImage> {
    let cells = snapshot.cbcr();
    let max = cells.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return None;
    }
    let edge = COLOR_SCOPE_CBCR_EDGE as usize;
    let denom = ln(1.0 + max as f32);
    let mut rgba = vec![0u8; edge * edge * 4];
    for row in 0..edge {
        let cr = (row as f32 + 0.5) / edge as f32 - 0.5;
        for col in 0..edge {
            let cb = (col as f32 + 0.5) / edge as f32 - 0.5;
            let count = cells[row * edge + col];
            let t = (ln(1.0 + count as f32) / denom).clamp(0.0, 1.0);
            let gain = 0.16 + 0.84 * t;
            let r = 0.5 + 1.5748 * cr;
            let g = 0.5 - 0.1873 * cb - 0.4681 * cr;
            let b = 0.5 + 1.8556 * cb;
            let pixel = [encode_unit(r), encode_unit(g), encode_unit(b)]
                .map(|v| (v * gain * 255.0).round() as u8);
            let at = (row * edge + col) * 4;
            rgba[at..at + 4].copy_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [edge, edge],
        &rgba,
    ))
}

fn encode_unit(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * powf(v, 1.0 / 2.4) - 0.055
    }
}

/// 一个域的两张直方图 + 计数行。
pub(super) fn domain_block(
    ui: &mut egui::Ui,
    snapshot: &ColorScopeSnapshot,
    domain: ColorScopeDomain,
    title: &str,
) {
    let (ticks, axis_note) = match domain {
        ColorScopeDomain::A | ColorScopeDomain::B => (LOG2_TICKS, "log2 绝对亮度 / EV"),
        ColorScopeDomain::C => (UNIT_TICKS, "sRGB 编码值"),
    };
    let luma = snapshot.luma(domain);
    let rgb = [
        snapshot.rgb(domain, 0),
        snapshot.rgb(domain, 1),
        snapshot.rgb(domain, 2),
    ];
    let luma_max = luma.iter().copied().max().unwrap_or(0);
    let rgb_max = rgb
        .iter()
        .flat_map(|c| c.iter())
        .copied()
        .max()
        .unwrap_or(0);

    ui.strong(title);
    ui.monospace(format!("luma（REC.709 权重）· {axis_note}"));
    plot(ui, &[(LUMA_COLOR, luma)], ticks, luma_max as f32);
    ui.monospace(format!("RGB parade（共用同一轴）· {axis_note}"));
    plot(
        ui,
        &[(R_COLOR, rgb[0]), (G_COLOR, rgb[1]), (B_COLOR, rgb[2])],
        ticks,
        rgb_max as f32,
    );
    let counts = snapshot.counts(domain);
    if let Some(ratios) = snapshot.ratios(domain) {
        ui.monospace(format!(
            "样本 {} · 低于轴 {:.2}% · 高于轴 {:.2}% · 零 {:.2}% · 触顶 {:.2}%",
            counts.samples,
            ratios.below * 100.0,
            ratios.above * 100.0,
            ratios.zero * 100.0,
            ratios.clip * 100.0,
        ));
    } else {
        ui.weak("无样本");
    }
    if matches!(domain, ColorScopeDomain::A | ColorScopeDomain::B)
        && let Some(mean) = snapshot.mean_log2(domain)
    {
        ui.monospace(format!("bin 均值 {mean:+.2} EV（越轴样本不计入）"));
    }
}

fn plot(ui: &mut egui::Ui, series: &[(egui::Color32, &[u32])], ticks: &[(f32, &str)], max: f32) {
    let width = ui.available_width().max(160.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, PLOT_HEIGHT), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, egui::CornerRadius::ZERO, egui::Color32::from_gray(16));
    let plot = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(rect.max.x, (rect.max.y - AXIS_STRIP).max(rect.min.y)),
    );
    for i in 0..=4 {
        let x = plot.left() + plot.width() * i as f32 / 4.0;
        painter.line_segment(
            [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
            egui::Stroke::new(1.0, egui::Color32::from_gray(36)),
        );
    }
    let denom = max.max(1.0);
    for (color, bins) in series {
        let n = bins.len().max(1);
        let bar_w = (plot.width() / n as f32).max(1.0);
        for (i, &count) in bins.iter().enumerate() {
            if count == 0 {
                continue;
            }
            let t = (count as f32 / denom).sqrt().clamp(0.0, 1.0);
            let x0 = plot.left() + i as f32 * bar_w;
            let top = plot.bottom() - t * plot.height();
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x0, top),
                    egui::pos2(x0 + bar_w, plot.bottom()),
                ),
                egui::CornerRadius::ZERO,
                *color,
            );
        }
    }
    let label_font = egui::FontId::monospace(9.0);
    for &(t, label) in ticks {
        let x = plot.left() + t.clamp(0.0, 1.0) * plot.width();
        painter.line_segment(
            [egui::pos2(x, plot.bottom()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0, egui::Color32::from_gray(80)),
        );
        let half = painter
            .layout_no_wrap(label.to_owned(), label_font.clone(), egui::Color32::WHITE)
            .size()
            .x
            * 0.5;
        let text_x = x.clamp(rect.left() + half + 1.0, rect.right() - half - 1.0);
        painter.text(
            egui::pos2(text_x, rect.bottom() - 1.0),
            egui::Align2::CENTER_BOTTOM,
            label,
            label_font.clone(),
            egui::Color32::from_gray(150),
        );
    }
    if max <= 0.0 {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "无样本",
            egui::FontId::proportional(11.0),
            egui::Color32::from_gray(110),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::encode_unit;

    #[test]
    fn srgb_encode_matches_shader_formula() {
        assert!((encode_unit(0.0)).abs() < 1e-6);
        assert!((encode_unit(1.0) - 1.0).abs() < 1e-6);
        assert!((encode_unit(0.5) - 0.735_357).abs() < 1e-3);
        assert!((encode_unit(4.0) - 1.0).abs() < 1e-6);
        assert!((encode_unit(-1.0)).abs() < 1e-6);
    }
}
