use bevy::{pbr::StandardMaterial, prelude::*};

#[derive(Debug, Default)]
pub struct HandleSwapReadback {
    pub mesh: Option<AssetId<Mesh>>,
    pub material: Option<AssetId<StandardMaterial>>,
}
