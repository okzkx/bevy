//! 着色器热重载 BRP 方法族：`shader_reload_status`（查询当前监听模式、已覆盖着色器与最近一次结果）
//! 与 `shader_reload`（手动触发指定着色器/公共片段或全量重载，供自动化验收与脚本调用）。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde::Deserialize;
use serde_json::{json, Value};

use ash_macros::system;

use crate::common::params::{invalid_params, parse_params_or_default, res, res_mut};
use ash_render_core::{ShaderReloadRecord, ShaderReloadState};

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ShaderReloadParams {
    /// 可选目标列表（入口 stem 或公共片段名，省略或传空数组表示全量重载）。
    targets: Option<Vec<String>>,
}

/// `ash_renderer/shader_reload_status`：只读返回着色器热重载当前运行态与最近一次重载记录。
#[system]
pub(crate) fn shader_reload_status(In(_params): In<Option<Value>>, world: &World) -> BrpResult {
    let state = res::<ShaderReloadState>(world)?;
    Ok(serialize_state(state))
}

/// `ash_renderer/shader_reload`：排入一次手动着色器重载请求（下一帧边界执行，随后可经
/// `shader_reload_status` 查 `generation` 与详细结果）。
#[system]
pub(crate) fn shader_reload(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let parsed: ShaderReloadParams = parse_params_or_default(params)?;
    let targets = validate_targets(parsed.targets)?;
    let mut state = res_mut::<ShaderReloadState>(world)?;
    let previous_generation = state.generation;
    let mode = state.mode.as_str();
    state.request_manual(targets.clone());
    Ok(json!({
        "accepted": true,
        "mode": mode,
        "previous_generation": previous_generation,
        "targets": targets,
    }))
}

fn validate_targets(targets: Option<Vec<String>>) -> Result<Option<Vec<String>>, bevy_remote::BrpError> {
    let Some(list) = targets else {
        return Ok(None);
    };
    if list.is_empty() {
        return Ok(None);
    }
    let mut cleaned = Vec::with_capacity(list.len());
    for item in list {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            return Err(invalid_params("targets 不允许包含空白着色器名称"));
        }
        cleaned.push(trimmed.to_owned());
    }
    Ok(Some(cleaned))
}

pub(crate) fn serialize_state(state: &ShaderReloadState) -> Value {
    json!({
        "mode": state.mode.as_str(),
        "shaders_dir": state.shaders_dir,
        "cache_dir": state.cache_dir,
        "fallback_reason": state.fallback_reason,
        "entry_count": state.entry_count,
        "common_count": state.common_count,
        "spirv_val_available": state.spirv_val_available,
        "startup_load_ms": state.startup_load_ms,
        "startup_cache_hits": state.startup_cache_hits,
        "startup_compiled_count": state.startup_compiled_count,
        "overridden_stems": state.overridden_stems,
        "success_count": state.success_count,
        "failure_count": state.failure_count,
        "generation": state.generation,
        "pending": state.has_pending_requests(),
        "last": state.last.as_ref().map(serialize_record),
    })
}

fn serialize_record(rec: &ShaderReloadRecord) -> Value {
    json!({
        "generation": rec.generation,
        "trigger": rec.trigger.as_str(),
        "ok": rec.ok,
        "elapsed_ms": rec.elapsed_ms,
        "stems": rec.stems,
        "rebuilt_pipelines": rec.rebuilt_pipelines,
        "changed_files": rec.changed_files,
        "error": rec.error,
        "requires_restart": rec.requires_restart,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_targets_normalizes_empty_and_rejects_blank_entries() {
        assert_eq!(validate_targets(None).unwrap(), None);
        assert_eq!(validate_targets(Some(vec![])).unwrap(), None);
        assert_eq!(
            validate_targets(Some(vec![" present_tonemap ".to_owned()])).unwrap(),
            Some(vec!["present_tonemap".to_owned()])
        );
        assert!(validate_targets(Some(vec!["   ".to_owned()])).is_err());
    }

    #[test]
    fn serialize_state_includes_last_record_and_counters() {
        let mut state = ShaderReloadState::default();
        state.set_watching("ash_renderer/shaders".to_owned(), 62, 27, true);
        state.record_failure(
            ash_render_core::ShaderReloadTrigger::Manual,
            12.5,
            vec!["present_tonemap".to_owned()],
            vec!["present_tonemap".to_owned()],
            "接口变化".to_owned(),
            true,
        );
        let json = serialize_state(&state);
        assert_eq!(json["mode"], "watching");
        assert_eq!(json["entry_count"], 62);
        assert_eq!(json["failure_count"], 1);
        assert_eq!(json["last"]["ok"], false);
        assert_eq!(json["last"]["requires_restart"], true);
    }
}
