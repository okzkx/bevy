mod assembly_cache;
mod asset_events;
mod asset_readiness;
mod drawlist_verify;
mod gltf_stream;
mod instance_ledger;
mod instance_snapshot;
mod lod_groups;
mod residency;

pub use asset_events::{material_texture_handles, material_texture_slots};
pub use asset_events::{AshAssetEventPlugin, AssetInvalidations, AssetRetirements};
pub use asset_readiness::{AshReadinessPlugin, AssetReadiness};
pub use drawlist_verify::DrawListVerify;
pub use gltf_stream::{
    launch_gltf_scene, AshGltfStreamPlugin, GltfStreamConfig, GltfStreamManager, ManagedSceneRoot,
    SceneLoaderMode, SceneResetEpoch, StreamingLoadProgress,
};
pub use instance_ledger::update_ledger;
pub use instance_ledger::{AshLedgerPlugin, InstanceLedger, InstanceRow};
pub use instance_snapshot::{
    apply_gap_mode, apply_residency_settings, collect_gap_census, collect_mesh_residency_rows,
    collect_resident_instances, ResidencySettingsUpdate,
};
pub use lod_groups::LodGroups;
pub use residency::{
    AshResidencyPlugin, GapMode, GapSnapshot, ImageMipDemand, LodDemand, MipStreamingStats,
    ResidencySet, ResidencySettings, ResidencyStats, UploadBudgetSettings,
};
