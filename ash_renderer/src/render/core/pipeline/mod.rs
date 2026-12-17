//! 管线骨架：按布局配方建管线并持有句柄（图形/compute/全屏三种），以及统一热重载重建助手。

pub(in crate::render) mod compute;
pub(in crate::render) mod fullscreen;
pub(in crate::render) mod graphics;
pub(crate) mod pipeline_reloader;
pub(crate) mod render_pack_lifecycle;
