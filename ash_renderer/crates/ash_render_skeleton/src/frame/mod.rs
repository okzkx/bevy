//! 一帧怎么跑：帧槽与同步（`frame_pool`）、功能输入集合（`render_features`）、场景资源
//! （`scene_resources`）、整帧录制编排（`record_frame`），以及影响整帧的设置（帧率同步、着色调试
//! 模式）。在 `passes` 之上，把各 pass 串成一帧。

pub mod core_render_packs;
pub mod feature_settings;
pub mod frame_pool;
pub mod frame_sync_settings;
pub mod frame_targets;
pub mod record_frame;
pub mod render_features;
pub mod scene_resources;
