//! 管线骨架：按布局配方建管线并持有句柄（图形/compute/全屏三种），以及统一热重载重建助手。

pub mod compute;
pub mod fullscreen;
pub mod graphics;
pub mod pipeline_reloader;
pub mod render_pack_lifecycle;
