use bevy::prelude::*;

/// mutate 请求（与 BRP 参数同形，egui 面板直接复用）：逐项可选，至少一项。
#[derive(Debug, Default)]
pub struct MutateAsset {
    /// 写入材质 base_color 的线性 RGBA 值。
    pub base_color: Option<[f32; 4]>,
    /// 改材质参数：metallic（`[0,1]`，PBR 面）。
    pub metallic: Option<f32>,
    /// 改材质参数：perceptual_roughness（`[0,1]`，PBR 面）。
    pub perceptual_roughness: Option<f32>,
    /// 复制源实体的 base_color_texture 槽；源材质无贴图时清空目标槽。
    pub slot_base_color_from: Option<Entity>,
    /// 改 Mesh 内容：POSITION 顶点绕原点均匀缩放系数。
    pub mesh_vertex_scale: Option<f32>,
    /// 改 Image 内容：base_color_texture 的 RGB 字节乘数（1.0 = 不变；不做色彩空间换算）。
    pub image_tint: Option<[f32; 3]>,
}
