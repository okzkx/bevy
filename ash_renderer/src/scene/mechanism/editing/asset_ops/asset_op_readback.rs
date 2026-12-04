use bevy::{image::Image, mesh::Mesh, pbr::StandardMaterial, prelude::*};

/// mutate 读回：动过的资产身份（写后读对账用）。
#[derive(Debug, Default)]
pub struct AssetOpReadback {
    pub material: Option<AssetId<StandardMaterial>>,
    pub mesh: Option<AssetId<Mesh>>,
    pub image: Option<AssetId<Image>>,
}
