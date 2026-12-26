//! 运行期着色器热重载子模块：外部 `shaders/` 目录探测、递归文件监听与防抖、帧边界安全重载系统。

mod shader_dir;
mod shader_reloader;
mod shader_watcher;

pub(in crate::driver) use shader_dir::is_dev_instance;
pub(crate) use shader_reloader::{load_startup_shaders, reload_shaders, ShaderHotReloader};
