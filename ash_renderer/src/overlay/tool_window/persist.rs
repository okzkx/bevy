//! 工具窗口 UI 状态的落盘：只存"怎么用窗口"（页/分组/可见/位置/尺寸），
//! 不存任何渲染设置——渲染开关仍由各 `*Settings` 资源与 BRP 决定。
//! 文件在运行目录的 `.temp/tool_window_ui.json`（已 gitignore；本工程从
//! `ash_renderer/` 启动时即 `ash_renderer/.temp/`），损坏或字段缺失时
//! 静默回退默认：UI 状态丢了不影响画面，也不阻塞启动。

use bevy::prelude::warn;

use super::ToolPage;

/// 落盘路径（相对运行目录 = 工程根）。
const UI_STATE_PATH: &str = ".temp/tool_window_ui.json";

/// 从磁盘读回的形状；`None` = 文件不存在或不可解析，调用方用默认值。
pub(super) struct SavedUiState {
    pub page: ToolPage,
    pub group_open: Vec<bool>,
    pub visible: bool,
    pub pos: [f32; 2],
    pub size: [f32; 2],
}

/// 读取上次的 UI 状态；任何字段不合规都整份丢弃，不做部分迁移。
pub(super) fn load() -> Option<SavedUiState> {
    let text = std::fs::read_to_string(UI_STATE_PATH).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let page = ToolPage::from_key(value.get("page")?.as_str()?)?;
    let group_open = value
        .get("group_open")?
        .as_array()?
        .iter()
        .map(|open| open.as_bool())
        .collect::<Option<Vec<_>>>()?;
    let visible = value.get("visible")?.as_bool()?;
    let pos = pair(value.get("pos")?)?;
    let size = pair(value.get("size")?)?;
    Some(SavedUiState {
        page,
        group_open,
        visible,
        pos,
        size,
    })
}

/// 写回 UI 状态：temp + rename，失败只 warn，不打断渲染。
pub(super) fn save(
    page: &str,
    group_open: &[bool],
    visible: bool,
    pos: [f32; 2],
    size: [f32; 2],
) {
    let value = serde_json::json!({
        "version": 1,
        "page": page,
        "group_open": group_open,
        "visible": visible,
        "pos": pos,
        "size": size,
    });
    let text = match serde_json::to_string_pretty(&value) {
        Ok(text) => text,
        Err(err) => {
            warn!("工具窗口 UI 状态序列化失败：{err}");
            return;
        }
    };
    if let Some(dir) = std::path::Path::new(UI_STATE_PATH).parent()
        && let Err(err) = std::fs::create_dir_all(dir)
    {
        warn!("工具窗口 UI 状态目录创建失败（{}）：{err}", dir.display());
        return;
    }
    let tmp = format!("{UI_STATE_PATH}.tmp");
    if let Err(err) = std::fs::write(&tmp, text) {
        warn!("工具窗口 UI 状态写入失败（{tmp}）：{err}");
        return;
    }
    if let Err(err) = std::fs::rename(&tmp, UI_STATE_PATH) {
        warn!("工具窗口 UI 状态替换失败（{UI_STATE_PATH}）：{err}");
    }
}

/// JSON 的 `[x, y]` → 两个有限 f32；长度或类型不对返回 None。
fn pair(value: &serde_json::Value) -> Option<[f32; 2]> {
    let array = value.as_array()?;
    if array.len() != 2 {
        return None;
    }
    let x = array[0].as_f64()? as f32;
    let y = array[1].as_f64()? as f32;
    (x.is_finite() && y.is_finite()).then_some([x, y])
}
