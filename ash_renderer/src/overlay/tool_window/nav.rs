//! 工具窗口的页面枚举、导航分组表与左栏导航树渲染。

use super::window_state::ToolWindowState;

/// 工具窗口的页面（导航顺序见 [`GROUPS`]）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(in crate::overlay) enum ToolPage {
    Pipeline,
    RayTracing,
    Culling,
    Shadow,
    Shading,
    Gi,
    Ssao,
    Sky,
    DirectLight,
    Color,
    Ssr,
    Post,
    FrameStats,
    Monitor,
    Camera,
    EntityTree,
}

impl ToolPage {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Pipeline => "渲染管线",
            Self::RayTracing => "光线求交",
            Self::Culling => "剔除与 LOD",
            Self::Shadow => "阴影",
            Self::Shading => "着色模式",
            Self::Gi => "全局光照（IBL / GI）",
            Self::Ssao => "环境光遮蔽 SSAO",
            Self::Sky => "程序化天空盒",
            Self::DirectLight => "直接光方向",
            Self::Color => "颜色校验",
            Self::Ssr => "屏幕空间反射",
            Self::Post => "后处理",
            Self::FrameStats => "帧统计",
            Self::Monitor => "持续监控",
            Self::Camera => "相机控制",
            Self::EntityTree => "实体层级树",
        }
    }

    /// 落盘用的稳定键（改中文标题不影响恢复；旧 `"ibl"` 键兼容跳到合并页）。
    pub(super) fn persist_key(self) -> &'static str {
        match self {
            Self::Pipeline => "pipeline",
            Self::RayTracing => "ray_tracing",
            Self::Culling => "culling",
            Self::Shadow => "shadow",
            Self::Shading => "shading",
            Self::Gi => "gi",
            Self::Ssao => "ssao",
            Self::Sky => "sky",
            Self::DirectLight => "direct_light",
            Self::Color => "color",
            Self::Ssr => "ssr",
            Self::Post => "post",
            Self::FrameStats => "frame_stats",
            Self::Monitor => "monitor",
            Self::Camera => "camera",
            Self::EntityTree => "entity_tree",
        }
    }

    pub(super) fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "pipeline" => Self::Pipeline,
            "ray_tracing" => Self::RayTracing,
            "culling" => Self::Culling,
            "shadow" => Self::Shadow,
            "shading" => Self::Shading,
            "gi" | "ibl" => Self::Gi,
            "ssao" => Self::Ssao,
            "sky" => Self::Sky,
            "direct_light" => Self::DirectLight,
            "color" => Self::Color,
            "ssr" => Self::Ssr,
            "post" => Self::Post,
            "frame_stats" => Self::FrameStats,
            "monitor" => Self::Monitor,
            "camera" => Self::Camera,
            "entity_tree" => Self::EntityTree,
            _ => return None,
        })
    }
}

/// 导航分组：(组名, 组内页面)，按显示顺序；渲染功能组按链上段序排。
pub(super) const GROUPS: &[(&str, &[ToolPage])] = &[
    ("管线", &[ToolPage::Pipeline]),
    (
        "渲染功能",
        &[
            ToolPage::RayTracing,
            ToolPage::Culling,
            ToolPage::Shadow,
            ToolPage::Shading,
            ToolPage::Gi,
            ToolPage::Ssao,
            ToolPage::Sky,
            ToolPage::DirectLight,
            ToolPage::Color,
            ToolPage::Ssr,
            ToolPage::Post,
        ],
    ),
    ("性能", &[ToolPage::FrameStats, ToolPage::Monitor]),
    ("场景", &[ToolPage::Camera, ToolPage::EntityTree]),
];

/// 导航树：分组标题点击折叠/展开，页面项点击切页，当前页高亮。
pub(super) fn show_nav(ui: &mut egui::Ui, state: &mut ToolWindowState) {
    for (i, (group, pages)) in GROUPS.iter().enumerate() {
        let open = state.group_open[i];
        let arrow = if open { "▼" } else { "▶" };
        if ui
            .selectable_label(
                false,
                egui::RichText::new(format!("{arrow} {group}")).strong(),
            )
            .clicked()
        {
            state.group_open[i] = !open;
            state.mark_dirty();
        }
        if !state.group_open[i] {
            continue;
        }
        ui.indent(group, |ui| {
            for &page in *pages {
                let resp = ui.selectable_label(state.page == page, page.title());
                if resp.clicked() {
                    state.page = page;
                    state.mark_dirty();
                }
            }
        });
    }
}
