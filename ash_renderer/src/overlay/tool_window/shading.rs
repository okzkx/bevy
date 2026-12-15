//! 着色模式页：场景着色模式单选（覆盖全部 13 种 [`RenderMode`]，含光照、几何、材质、IBL 与 SSAO）。

use crate::render::RenderMode;

/// 单选钮分组：(组名, 组内模式)，按显示顺序覆盖全部 [`RenderMode::ALL`]。
const GROUPS: &[(&str, &[RenderMode])] = &[
    ("光照", &[RenderMode::Lambert, RenderMode::Unlit]),
    (
        "几何",
        &[RenderMode::Normal, RenderMode::Position, RenderMode::Depth],
    ),
    (
        "G-buffer 材质通道",
        &[
            RenderMode::Metallic,
            RenderMode::Roughness,
            RenderMode::AmbientOcclusion,
            RenderMode::Reflectance,
        ],
    ),
    (
        "环境光照 IBL",
        &[
            RenderMode::IblDiffuse,
            RenderMode::IblSpecular,
            RenderMode::ProbeBuckets,
        ],
    ),
    ("环境光遮蔽", &[RenderMode::Ssao]),
];

/// 着色模式页的一次构建输入。
pub(in crate::overlay) struct ShadingPage<'a> {
    pub(in crate::overlay) mode: &'a mut RenderMode,
}

impl ShadingPage<'_> {
    pub(in crate::overlay) fn show(self, ui: &mut egui::Ui) {
        let Self { mode } = self;
        for (i, (title, modes)) in GROUPS.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            ui.strong(*title);
            ui.horizontal_wrapped(|ui| {
                for &m in *modes {
                    let text = match m {
                        RenderMode::AmbientOcclusion => "ao（材质）",
                        RenderMode::IblDiffuse => "ibl_diffuse（漫反射）",
                        RenderMode::IblSpecular => "ibl_specular（高光）",
                        RenderMode::ProbeBuckets => "probe_buckets（16 桶）",
                        RenderMode::Ssao => "ssao（屏幕空间）",
                        _ => m.label(),
                    };
                    ui.selectable_value(mode, m, text);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::GROUPS;
    use crate::render::RenderMode;

    #[test]
    fn shading_page_covers_all_render_modes_without_duplicates() {
        let listed: Vec<RenderMode> = GROUPS
            .iter()
            .flat_map(|(_, modes)| modes.iter().copied())
            .collect();
        assert_eq!(listed.len(), RenderMode::ALL.len());
        for mode in RenderMode::ALL {
            assert_eq!(
                listed.iter().filter(|&&m| m == mode).count(),
                1,
                "RenderMode::{mode:?} 在 ShadingPage 中必须恰好出现一次"
            );
        }
    }
}
