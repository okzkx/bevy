//! 实体属性检查器 UI：渲染语义标题栏、材质/光源摘要卡片、GPU 渲染资源只读检查器、
//! Transform DragValue 拖拽编辑与组件反射清单。

use bevy::prelude::*;

use crate::scene::{CameraFocusRequest, SelectedEntity, SelectionSource, TransformEdit};

use super::details::{format_bytes, LightSummary, MaterialSummary, SelectedDetails, TextureSlotRow};
use super::gpu_inspector::EntityGpuResources;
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
    focus_request: &mut CameraFocusRequest,
) -> Option<(Entity, TransformEdit)> {
    egui::ScrollArea::vertical()
        .id_salt("实体属性")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            show_details(ui, details, previews, selected, drag, focus_request)
        })
        .inner
}

fn show_details(
    ui: &mut egui::Ui,
    details: &SelectedDetails,
    previews: &mut TexturePreviewHandles,
    selected: &mut SelectedEntity,
    drag: &mut TransformDragCache,
    focus_request: &mut CameraFocusRequest,
) -> Option<(Entity, TransformEdit)> {
    if details.entity.is_none() && details.light_slot.is_none() {
        ui.weak("左键点击 3D 场景物体或左侧节点查看属性与 GPU 资源");
        return None;
    }
    if !details.exists {
        selected.clear(SelectionSource::EntityTree);
        ui.weak("（选中目标已不存在，已清空选择）");
        return None;
    }

    // —— 标题栏 + 快捷动作 ——
    ui.horizontal_wrapped(|ui| {
        let title = match (&details.name, details.entity, details.light_slot) {
            (Some(name), _, _) => format!("选中：{name}"),
            (None, Some(e), _) => format!("选中：实体 #{}", e.index()),
            (None, None, Some(slot)) => format!("选中：局部光源 槽 #{slot}"),
            (None, None, None) => "选中目标".to_owned(),
        };
        ui.strong(title);
        if ui.small_button("聚焦 (F)").clicked() {
            focus_request.request();
        }
        if ui.small_button("× 清选").clicked() {
            selected.clear(SelectionSource::EntityTree);
        }
    });

    if let Some(entity) = details.entity {
        let mut meta = format!("实体 {entity}");
        if let Some(children) = details.children {
            meta.push_str(&format!(" · 子节点 {children}"));
            if details.subtree_renderable_count > 0 {
                meta.push_str(&format!(
                    "（子树含 {} 个可绘网格）",
                    details.subtree_renderable_count
                ));
            }
        }
        ui.monospace(meta);
    }
    if let Some(name) = &details.mesh_name {
        ui.monospace(format!("网格   {name}"));
    }
    if let Some(name) = &details.material_name {
        ui.monospace(format!("材质   {name}"));
    }

    // —— 光源属性卡片 ——
    if let Some(light) = details.light_card {
        ui.add_space(4.0);
        show_light_card(ui, light);
    }

    // —— 材质摘要卡片 ——
    if let Some(mat) = details.material_card {
        ui.add_space(4.0);
        show_material_card(ui, mat);
    }

    // —— GPU 渲染资源卡片（实例与通道 / 网格资产 / 贴图槽位 + 去重显存小计）——
    if let Some(gpu) = &details.gpu_resources {
        ui.add_space(4.0);
        show_gpu_resources_card(ui, gpu, &details.textures, previews);
    } else if !details.textures.is_empty() {
        for row in &details.textures {
            show_texture_row(ui, row, previews);
        }
    }

    // —— Transform 拖拽编辑 ——
    let mut edit = None;
    if let (Some(entity), Some(t)) = (details.entity, details.local) {
        ui.separator();
        ui.strong("空间变换 (Transform)");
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
            "全局平移 ({:+.3}, {:+.3}, {:+.3})",
            g.x, g.y, g.z
        ));
    }

    // —— 组件反射清单 ——
    if let Some(entity) = details.entity
        && !details.component_rows.is_empty()
    {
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
    }
    edit
}

fn color_swatch(ui: &mut egui::Ui, rgb: [f32; 3]) {
    let c = egui::Color32::from_rgb(
        (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
    );
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 2.0, c);
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(160)),
        egui::StrokeKind::Inside,
    );
}

fn show_material_card(ui: &mut egui::Ui, mat: MaterialSummary) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.strong("材质");
            color_swatch(
                ui,
                [
                    mat.base_color_srgb[0],
                    mat.base_color_srgb[1],
                    mat.base_color_srgb[2],
                ],
            );
            ui.monospace(format!(
                "({:.2},{:.2},{:.2},a={:.2}) · M {:.2} · R {:.2}",
                mat.base_color_srgb[0],
                mat.base_color_srgb[1],
                mat.base_color_srgb[2],
                mat.base_color_srgb[3],
                mat.metallic,
                mat.roughness,
            ));
        });
        let alpha_detail = match mat.alpha_cutoff {
            Some(c) => format!("{}({c:.2})", mat.alpha_mode_label),
            None => mat.alpha_mode_label.to_owned(),
        };
        let mut line = format!(
            "{alpha_detail} · 双面:{} · 反射:{:.2}",
            if mat.double_sided { "是" } else { "否" },
            mat.reflectance
        );
        let max_em = mat.emissive_rgb[0]
            .max(mat.emissive_rgb[1])
            .max(mat.emissive_rgb[2]);
        if max_em > 1e-4 || mat.has_emissive_tex {
            line.push_str(&format!(
                " · 自发光({:.1},{:.1},{:.1}){}",
                mat.emissive_rgb[0],
                mat.emissive_rgb[1],
                mat.emissive_rgb[2],
                if mat.has_emissive_tex { "+图" } else { "" }
            ));
        }
        ui.monospace(line);
    });
}

fn show_light_card(ui: &mut egui::Ui, light: LightSummary) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.strong(format!("光源属性 · {}", light.kind_label));
        ui.horizontal(|ui| {
            color_swatch(ui, light.color_srgb);
            ui.monospace(format!(
                "颜色 ({:.2}, {:.2}, {:.2}) · {} {:.1}",
                light.color_srgb[0],
                light.color_srgb[1],
                light.color_srgb[2],
                light.strength_label,
                light.strength_value,
            ));
        });
        let mut line = format!("阴影 {}", if light.shadows_enabled { "开" } else { "关" });
        if let Some(r) = light.range {
            line.push_str(&format!(" · 作用半径 {r:.2} m"));
        }
        if let Some((inner, outer)) = light.cone_deg {
            line.push_str(&format!(" · 锥角 {inner:.1}°/{outer:.1}°"));
        }
        if let Some(slot) = light.light_slot {
            line.push_str(&format!(" · GPU 槽 #{slot}"));
        }
        ui.monospace(line);
        if let Some(p) = light.world_pos {
            ui.monospace(format!("世界位置 ({:+.2}, {:+.2}, {:+.2})", p[0], p[1], p[2]));
        }
    });
}

fn show_gpu_resources_card(
    ui: &mut egui::Ui,
    gpu: &EntityGpuResources,
    textures: &[TextureSlotRow],
    previews: &mut TexturePreviewHandles,
) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.strong("GPU 渲染资源");

        // 1. 实例与通道
        let inst_str = gpu
            .instance_slot
            .map_or_else(|| "未分配".to_owned(), |s| format!("#{s}"));
        let mat_str = gpu
            .material_slot
            .map_or_else(|| "未分配".to_owned(), |s| format!("#{s}"));
        ui.monospace(format!(
            "实例槽 {inst_str} · 材质槽 {mat_str} · 通道 {}",
            gpu.render_pass_label
        ));
        let frustum_str = match gpu.vis_diag.frustum_visible {
            Some(true) => "可见",
            Some(false) => "视锥剔除",
            None => "采样中",
        };
        let hiz_str = match gpu.vis_diag.hiz_visible {
            Some(true) => "可见",
            Some(false) => "Hi-Z 遮挡",
            None => "采样中",
        };
        let lod_str = match gpu.vis_diag.lod_level {
            Some(lv) => format!("L{lv}"),
            None => "采样中".to_owned(),
        };
        ui.monospace(format!(
            "可见性（异步两帧前）视锥:{frustum_str} · Hi-Z:{hiz_str} · LOD:{lod_str}{}",
            if gpu.emissive_gi { " · 自发光 GI" } else { "" }
        ));

        ui.separator();

        // 2. 网格资产
        if gpu.mesh_resident {
            ui.monospace(format!(
                "网格 常驻 · 顶点 {} · 三角形 {}",
                gpu.vertex_count, gpu.triangle_count
            ));
            ui.monospace(format!(
                "网格池 顶点 {} + 索引 {} = {}",
                format_bytes(gpu.vertex_bytes),
                format_bytes(gpu.index_bytes),
                format_bytes(gpu.vertex_bytes.saturating_add(gpu.index_bytes)),
            ));
            if let Some(sz) = gpu.world_aabb_size {
                ui.monospace(format!(
                    "世界尺寸 {:.2} × {:.2} × {:.2} m · LOD {}/{} · 光追 BLAS: {}",
                    sz[0], sz[1], sz[2], gpu.lod_resident, gpu.lod_total, gpu.blas_status
                ));
            } else {
                ui.monospace(format!(
                    "LOD {}/{} · 光追 BLAS: {}",
                    gpu.lod_resident, gpu.lod_total, gpu.blas_status
                ));
            }
        } else {
            ui.monospace(format!(
                "网格 尚未驻留 · LOD {}/{} · 光追 BLAS: {}",
                gpu.lod_resident, gpu.lod_total, gpu.blas_status
            ));
        }

        // 3. 贴图槽位
        if !textures.is_empty() {
            ui.separator();
            ui.monospace(format!("贴图槽位（{} 个）", textures.len()));
            for row in textures {
                show_texture_row(ui, row, previews);
            }
        }

        // 4. 资产显存小计（多实例共享说明）
        ui.separator();
        let mesh_bytes = gpu.vertex_bytes.saturating_add(gpu.index_bytes);
        ui.monospace(format!(
            "资产显存小计：{}（网格 {} + 去重贴图 {}，共享资产不重复计）",
            format_bytes(gpu.asset_vram_subtotal),
            format_bytes(mesh_bytes),
            format_bytes(gpu.unique_texture_bytes),
        ));
    });
}

fn show_texture_row(
    ui: &mut egui::Ui,
    row: &TextureSlotRow,
    previews: &mut TexturePreviewHandles,
) {
    ui.horizontal(|ui| {
        if let Some(thumb) = &row.thumb {
            show_thumb(ui, previews, row.id, thumb);
        }
        ui.vertical(|ui| {
            let head = match &row.name {
                Some(name) => format!("{} · {name}", row.label),
                None => row.label.to_owned(),
            };
            ui.monospace(head);
            if let Some(g) = row.gpu {
                let res_text = if g.resident_base_mip > 0
                    && (g.width != g.full_width || g.height != g.full_height)
                {
                    format!(
                        "{}×{}（全清 {}×{}, base mip {}）",
                        g.width, g.height, g.full_width, g.full_height, g.resident_base_mip
                    )
                } else {
                    format!("{}×{}", g.width, g.height)
                };
                ui.weak(format!(
                    "槽 #{} / 采 #{} · {res_text} · {} · {} mip · {}",
                    g.tex_slot,
                    g.sampler_slot,
                    g.format_label,
                    g.mip_levels,
                    format_bytes(g.gpu_bytes),
                ));
            } else {
                ui.weak("尚未驻留 GPU 缓存");
            }
        });
    });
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
