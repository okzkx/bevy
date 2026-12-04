use bevy::prelude::*;

/// 本帧输入仲裁结果（写方每帧整体覆写）。
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct PointerCapture {
    /// 光标位置上最顶层是 UI 浮动层（鼠标按下/滚轮让给 UI）；光标离窗为 false。
    pub over_ui: bool,
    /// UI 正在占用键盘（文本编辑中，漫游键让给 UI）。
    pub wants_keyboard: bool,
}
