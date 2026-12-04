//! overlay 发布鼠标与键盘占用状态，场景输入系统据此决定是否处理输入。
//! 写方挂 [`PointerCaptureSet`]，读方排在其后以保证同帧写后读；没有写方时默认不占用输入。
//!
//! 一类型一文件：`PointerCapture` / `PointerCaptureSet` 各占一个子文件，本 `mod.rs`
//! 统一重导出，旧导入路径 `interaction::pointer_capture::X` 保持不变。

mod pointer_capture_set;
mod pointer_capture_type;

pub use self::pointer_capture_set::PointerCaptureSet;
pub use self::pointer_capture_type::PointerCapture;
