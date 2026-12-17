//! 实体属性检查器 UI：渲染语义行、Transform DragValue 拖拽编辑与组件反射清单。

use bevy::prelude::*;

use crate::scene::{SelectedEntity, SelectionSource, TransformEdit};

use super::details::SelectedDetails;
use super::thumbnails::{show_thumb, TexturePreviewHandles};

/// 旋转拖拽缓存：按住的整段拖拽期内欧拉三元组冻结在按下帧的表示分支，
/// 防止跨 ±90°/±180° 欧拉分解边界时另两位翻转造成姿态闪烁。
#[derive(Resource, Default)]
pub(in crate::overlay) struct TransformDragCache(Option<(Entity, [f32; 3])>);

/// 右栏属性区外壳：整栏独立滚动，返回一次 Transform 编辑（有拖改时）。
pub(super) fn show_details_panel(
    ui: &mut egui::Ui,
    details: &SelectedDetails,
    previews: &mut TexturePreviewHandles,
    selected: &mut SelectedEntity,
    drag: &mut TransformDragCache,
) -> Option<(Entity, TransformEdit)> {
    egui::ScrollArea::vertical()
        .id_salt("实体属性")
        .auto_shrink([false, false])
        .show(ui, |ui| show_details(ui, details, previews, selected, drag))
        .inner
}

fn show_details(
    ui: &mut egui::Ui,
    details: &SelectedDetails,
    previews: &mut TexturePreviewHandles,
    selected: &mut SelectedEntity,
    drag: &mut TransformDragCache,
) -> Option<(Entity, TransformEdit)> {
    let Some(entity) = details.entity else {
        ui.weak("点选节点查看属性（编辑目标从这里来）");
        return None;
    };
    if !details.exists {
        selected.clear(SelectionSource::EntityTree);
        ui.weak("（选中实体已不存在，已清空选择）");
        return None;
    }
    ui.strong(match &details.name {
        Some(name) => format!("选中：{name}"),
        None => format!("选中：实体 #{}", entity.index()),
    });
    if let Some(children) = details.children {
        ui.monospace(format!("子节点 {children}"));
    }
    if let Some(name) = &details.mesh_name {
        ui.monospace(format!("网格   {name}"));
    }
    if let Some(name) = &details.material_name {
        ui.monospace(format!("材质   {name}"));
    }
    for row in &details.textures {
        ui.horizontal(|ui| {
            if let Some(thumb) = &row.thumb {
                show_thumb(ui, previews, row.id, thumb);
            }
            ui.monospace(match &row.name {
                Some(name) => format!("贴图 {} {name}", row.label),
                None => format!("贴图 {}", row.label),
            });
        });
    }

    let mut edit = None;
    if let Some(t) = details.local {
        if drag.0.as_ref().is_some_and(|(e, _)| *e != entity) {
            drag.0 = None;
        }
        let (mut translation, mut scale) = (t.translation, t.scale);
        let mut rot_dragged = [false; 3];
        {
            let drag_euler: &mut [f32; 3] = &mut drag.0.get_or_insert((entity, t.euler_yxz_deg)).1;
            egui::Grid::new("transform_edit")
                .num_columns(4)
                .show(ui, |ui| {
                    ui.monospace("平移");
                    drag_vec3(ui, &mut translation, 0.05, "");
                    ui.end_row();
                    ui.monospace("旋转");
                    rot_dragged = drag_vec3(ui, drag_euler, 1.0, "°");
                    ui.end_row();
                    ui.monospace("缩放");
                    drag_vec3(ui, &mut scale, 0.02, "");
                    ui.end_row();
                });
        }
        let euler_written = drag.0.as_ref().map_or(t.euler_yxz_deg, |(_, e)| *e);
        if !rot_dragged.iter().any(|&d| d) {
            drag.0 = None;
        }
        if translation != t.translation || euler_written != t.euler_yxz_deg || scale != t.scale {
            edit = Some((
                entity,
                TransformEdit {
                    translation: Some(Vec3::from_array(translation)),
                    rotation_euler_deg: Some(Vec3::from_array(euler_written)),
                    scale: Some(Vec3::from_array(scale)),
                },
            ));
        }
    }
    if let Some(g) = details.global_translation {
        ui.monospace(format!(
            "全局  平移 ({:+.3}, {:+.3}, {:+.3})",
            g.x, g.y, g.z
        ));
    }

    ui.separator();
    ui.strong(format!("组件 {}", details.component_rows.len()));
    for row in &details.component_rows {
        match &row.fields {
            Some(fields) => {
                egui::CollapsingHeader::new(egui::RichText::new(&row.name).monospace())
                    .id_salt(format!("{}/{}", entity.index(), row.name))
                    .default_open(false)
                    .show(ui, |ui| {
                        for (fname, fvalue) in fields {
                            ui.horizontal(|ui| {
                                ui.monospace(fname.as_str());
                                ui.weak(fvalue.as_str());
                            });
                        }
                    });
            }
            None => {
                ui.monospace(row.name.as_str());
            }
        }
    }
    edit
}

fn drag_vec3(ui: &mut egui::Ui, v: &mut [f32; 3], speed: f32, suffix: &str) -> [bool; 3] {
    let mut dragged = [false; 3];
    ui.horizontal(|ui| {
        for (i, x) in v.iter_mut().enumerate() {
            let resp = ui.add(
                egui::DragValue::new(x)
                    .speed(speed)
                    .suffix(suffix)
                    .max_decimals(if suffix.is_empty() { 3 } else { 1 }),
            );
            dragged[i] = resp.dragged() || resp.is_pointer_button_down_on();
        }
    });
    dragged
}
