//! 轻量 glTF/glb 流式分批进场器：绕开 Bevy 整包同步读取墙，秒读 JSON 骨架并按视距在后台
//! 分批随机 `seek` 构建网格与解码贴图，保留原 `#Scene0` 整包路径作对照与自动回退。

mod gltf_header;
mod gltf_image_reader;
mod gltf_mesh_reader;
mod gltf_skeleton_builder;
mod gltf_stream_config;
mod gltf_stream_manager;
mod gltf_stream_workers;
mod managed_scene_root;
mod scene_reset_epoch;
mod streaming_load_progress;

pub use gltf_stream_config::{GltfStreamConfig, SceneLoaderMode};
pub use gltf_stream_manager::{launch_gltf_scene, AshGltfStreamPlugin, GltfStreamManager};
pub use managed_scene_root::ManagedSceneRoot;
pub use scene_reset_epoch::SceneResetEpoch;
pub use streaming_load_progress::StreamingLoadProgress;
