//! 自研轻量 PBR 纯数据材质资产（[`AshMaterial`]）与实体材质组件（[`AshMeshMaterial`]）。
//!
//! 仅保存 CPU 侧纯数据与贴图句柄，零 `bevy_pbr` / `bevy_render` / `wgpu` 依赖；字段默认值与
//! glTF 材质语义对齐（白基色、零金属、0.5 感知粗糙度、0.5 介电体反射率、不透明单面），
//! 同时为步骤 18 扩展次世代材质属性预留独立承载点。

use bevy::{
    asset::{AsAssetId, Asset, AssetId, Handle},
    color::{Color, LinearRgba},
    ecs::{component::Component, reflect::ReflectComponent},
    image::Image,
    material::AlphaMode,
    prelude::{Deref, DerefMut, Reflect, ReflectDefault},
};

/// 自研渲染器纯数据 PBR 材质资产（字段与 GPU `MaterialRecord` 五槽及标量参数同源）。
#[derive(Asset, Reflect, Clone, Debug)]
#[reflect(Default, Debug, Clone)]
pub struct AshMaterial {
    /// 基础反射率颜色因子（与 `base_color_texture` 相乘）。
    pub base_color: Color,
    /// 基础色贴图（sRGB）。
    #[dependency]
    pub base_color_texture: Option<Handle<Image>>,
    /// 自发光线性颜色因子（已乘入 `emissive_strength`）。
    pub emissive: LinearRgba,
    /// 自发光贴图（sRGB）。
    #[dependency]
    pub emissive_texture: Option<Handle<Image>>,
    /// 线性感知粗糙度（`[0, 1]`，默认 `0.5`，与 Filament / glTF 同口径）。
    pub perceptual_roughness: f32,
    /// 金属度（`[0, 1]`，默认 `0.0`）。
    pub metallic: f32,
    /// 金属度（B 通道）与粗糙度（G 通道）组合贴图（线性）。
    #[dependency]
    pub metallic_roughness_texture: Option<Handle<Image>>,
    /// 非金属高光反射率标量（`[0, 1]`，默认 `0.5` → 4% F0）。
    pub reflectance: f32,
    /// 切线空间法线贴图（线性）。
    #[dependency]
    pub normal_map_texture: Option<Handle<Image>>,
    /// 环境光遮蔽贴图（R 通道，线性）。
    #[dependency]
    pub occlusion_texture: Option<Handle<Image>>,
    /// 是否双面渲染（关闭背面剔除并在片元端按面对方向翻转法线）。
    pub double_sided: bool,
    /// 是否跳过光照直出基础色（与 glTF `KHR_materials_unlit` 同义）。
    pub unlit: bool,
    /// 透明度模式（Opaque / Mask(cutoff) / Blend 等）。
    pub alpha_mode: AlphaMode,
}

impl Default for AshMaterial {
    fn default() -> Self {
        Self {
            base_color: Color::WHITE,
            base_color_texture: None,
            emissive: LinearRgba::BLACK,
            emissive_texture: None,
            perceptual_roughness: 0.5,
            metallic: 0.0,
            metallic_roughness_texture: None,
            reflectance: 0.5,
            normal_map_texture: None,
            occlusion_texture: None,
            double_sided: false,
            unlit: false,
            alpha_mode: AlphaMode::Opaque,
        }
    }
}

/// 挂在可渲染图元实体上的材质句柄组件（替代 `bevy::pbr::MeshMaterial3d<StandardMaterial>`）。
#[derive(Component, Clone, Debug, Default, PartialEq, Eq, Deref, DerefMut, Reflect)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct AshMeshMaterial(pub Handle<AshMaterial>);

impl From<Handle<AshMaterial>> for AshMeshMaterial {
    fn from(handle: Handle<AshMaterial>) -> Self {
        Self(handle)
    }
}

impl From<AshMeshMaterial> for AssetId<AshMaterial> {
    fn from(material: AshMeshMaterial) -> Self {
        material.id()
    }
}

impl From<&AshMeshMaterial> for AssetId<AshMaterial> {
    fn from(material: &AshMeshMaterial) -> Self {
        material.id()
    }
}

impl AsAssetId for AshMeshMaterial {
    type Asset = AshMaterial;

    fn as_asset_id(&self) -> AssetId<Self::Asset> {
        self.id()
    }
}
