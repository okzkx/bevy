//! 流式进场与渐进式 Mipmap 流送的 BRP 读数与热调参数接口：
//! - `ash_renderer/streaming_stats`（只读）：返回骨架耗时、网格/贴图进场进度、Mip 低清/高清统计与当前预算；
//! - `ash_renderer/streaming_set`（读写）：运行期热调每帧上传预算、低清保底尺寸、Mip 流送开关与默认加载器模式。

use bevy::prelude::*;
use bevy_remote::BrpResult;
use serde_json::{json, Value};

use ash_macros::system;

use crate::common::params::{invalid_params, parse_params_or_default, res, res_mut};
use ash_scene::{
    GltfStreamConfig, MipStreamingStats, SceneLoaderMode, StreamingLoadProgress,
    UploadBudgetSettings,
};

fn snapshot_json(
    progress: &StreamingLoadProgress,
    mip: &MipStreamingStats,
    budget: &UploadBudgetSettings,
    config: &GltfStreamConfig,
) -> Value {
    json!({
        "scene": {
            "active": progress.active,
            "path": progress.scene_path,
            "mode": progress.loader_mode,
            "fallback_reason": progress.fallback_reason,
            "skeleton_ms": progress.skeleton_ms,
            "total_nodes": progress.total_nodes,
            "total_primitives": progress.total_primitives,
            "meshes_ready": progress.meshes_ready,
            "meshes_total": progress.meshes_total,
            "meshes_failed": progress.meshes_failed,
            "images_ready": progress.images_ready,
            "images_total": progress.images_total,
            "images_failed": progress.images_failed,
        },
        "mip": {
            "tracked_images": mip.tracked_images,
            "tail_only_images": mip.tail_only_images,
            "full_res_images": mip.full_res_images,
            "downgraded_images": mip.downgraded_images,
            "in_flight_bcn_jobs": mip.in_flight_bcn_jobs,
            "tail_bytes": mip.tail_bytes,
            "full_bytes": mip.full_bytes,
            "upgrades_total": mip.upgrades_total,
            "downgrades_total": mip.downgrades_total,
            "deferred_frames_total": mip.deferred_frames_total,
            "last_frame_meshes": mip.last_frame_meshes,
            "last_frame_images": mip.last_frame_images,
            "last_frame_bytes": mip.last_frame_bytes,
            "last_frame_ms": mip.last_frame_ms,
        },
        "budget": {
            "enabled": budget.enabled,
            "max_frame_ms": budget.max_frame_ms,
            "max_bytes_per_frame": budget.max_bytes_per_frame,
            "max_meshes_per_frame": budget.max_meshes_per_frame,
            "max_images_per_frame": budget.max_images_per_frame,
            "mip_streaming_enabled": budget.mip_streaming_enabled,
            "tail_max_dim": budget.tail_max_dim,
        },
        "config": {
            "default_mode": config.default_mode.as_str(),
            "meshes_per_frame": config.meshes_per_frame,
            "images_per_frame": config.images_per_frame,
            "insert_budget_ms": config.insert_budget_ms,
        },
    })
}

/// 供 `editor_snapshot` 复用的流送状态只读快照。
pub(crate) fn streaming_snapshot_json(world: &World) -> Option<Value> {
    let progress = world.get_resource::<StreamingLoadProgress>()?;
    let mip = world.get_resource::<MipStreamingStats>()?;
    let budget = world.get_resource::<UploadBudgetSettings>()?;
    let config = world.get_resource::<GltfStreamConfig>()?;
    Some(snapshot_json(progress, mip, budget, config))
}

/// `ash_renderer/streaming_stats`：只读流式进场与 Mipmap 流送全景读数。
#[system]
pub(crate) fn streaming_stats(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let progress = res::<StreamingLoadProgress>(world)?;
    let mip = res::<MipStreamingStats>(world)?;
    let budget = res::<UploadBudgetSettings>(world)?;
    let config = res::<GltfStreamConfig>(world)?;
    Ok(snapshot_json(progress, mip, budget, config))
}

/// `ash_renderer/streaming_set` 的请求参数（全部可选，缺省保持原值）。
#[derive(serde::Deserialize, Default)]
struct StreamingSetParams {
    budget_enabled: Option<bool>,
    max_frame_ms: Option<f32>,
    max_bytes_per_frame: Option<u64>,
    max_meshes_per_frame: Option<usize>,
    max_images_per_frame: Option<usize>,
    mip_streaming_enabled: Option<bool>,
    tail_max_dim: Option<u32>,
    default_mode: Option<String>,
    stream_meshes_per_frame: Option<usize>,
    stream_images_per_frame: Option<usize>,
    insert_budget_ms: Option<f32>,
    #[serde(default)]
    reset: bool,
}

/// `ash_renderer/streaming_set`：运行期调整每帧上传预算、低清保底尺寸、Mip 流送开关与默认加载模式。
#[system]
pub(crate) fn streaming_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: StreamingSetParams = parse_params_or_default(params)?;
    if p.max_frame_ms.is_some_and(|v| !v.is_finite() || v < 0.0) {
        return Err(invalid_params("max_frame_ms 必须是非负有限毫秒数"));
    }
    if p.insert_budget_ms
        .is_some_and(|v| !v.is_finite() || v <= 0.0)
    {
        return Err(invalid_params("insert_budget_ms 必须是正有限毫秒数"));
    }
    let parsed_mode = match p.default_mode.as_deref() {
        Some(raw) => Some(SceneLoaderMode::parse(raw).map_err(invalid_params)?),
        None => None,
    };

    {
        let mut budget = res_mut::<UploadBudgetSettings>(world)?;
        if p.reset {
            *budget = UploadBudgetSettings::default();
        }
        if let Some(v) = p.budget_enabled {
            budget.enabled = v;
        }
        if let Some(v) = p.max_frame_ms {
            budget.max_frame_ms = v;
        }
        if let Some(v) = p.max_bytes_per_frame {
            budget.max_bytes_per_frame = v;
        }
        if let Some(v) = p.max_meshes_per_frame {
            budget.max_meshes_per_frame = v;
        }
        if let Some(v) = p.max_images_per_frame {
            budget.max_images_per_frame = v;
        }
        if let Some(v) = p.mip_streaming_enabled {
            budget.mip_streaming_enabled = v;
        }
        if let Some(v) = p.tail_max_dim {
            budget.tail_max_dim = v;
        }
        budget.clamp_all();
    }

    {
        let mut config = res_mut::<GltfStreamConfig>(world)?;
        if p.reset {
            *config = GltfStreamConfig::default();
        }
        if let Some(mode) = parsed_mode {
            config.default_mode = mode;
        }
        if let Some(v) = p.stream_meshes_per_frame {
            config.meshes_per_frame = v.max(1);
        }
        if let Some(v) = p.stream_images_per_frame {
            config.images_per_frame = v.max(1);
        }
        if let Some(v) = p.insert_budget_ms {
            config.insert_budget_ms = v.min(100.0);
        }
    }

    let progress = res::<StreamingLoadProgress>(world)?;
    let mip = res::<MipStreamingStats>(world)?;
    let budget = res::<UploadBudgetSettings>(world)?;
    let config = res::<GltfStreamConfig>(world)?;
    Ok(snapshot_json(progress, mip, budget, config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_serializes_all_streaming_sections() {
        let progress = StreamingLoadProgress {
            active: true,
            scene_path: "scenes/indoor/zero_day/zero_day_measure_one.glb".into(),
            loader_mode: "stream",
            skeleton_ms: 72.5,
            total_nodes: 8507,
            total_primitives: 7159,
            meshes_ready: 500,
            meshes_total: 7159,
            images_ready: 100,
            images_total: 358,
            ..Default::default()
        };
        let mip = MipStreamingStats {
            tracked_images: 100,
            tail_only_images: 80,
            full_res_images: 20,
            upgrades_total: 20,
            ..Default::default()
        };
        let v = snapshot_json(
            &progress,
            &mip,
            &UploadBudgetSettings::default(),
            &GltfStreamConfig::default(),
        );
        assert_eq!(v["scene"]["meshes_total"], 7159);
        assert_eq!(v["mip"]["tail_only_images"], 80);
        assert_eq!(v["budget"]["tail_max_dim"], 128);
        assert_eq!(v["config"]["default_mode"], "stream");
    }
}
