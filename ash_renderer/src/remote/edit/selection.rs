//! 场景点选与选中态远程协议壳：`ash_renderer/pick_at`、`selection_get`、`selection_set`。
//! 全部读写复用 `scene` 机制层统一 [`SelectedEntity`] 与 [`execute_scene_pick`]，与交互点击同源。

use bevy::{
    prelude::*,
    remote::{BrpError, BrpResult},
    window::{PrimaryWindow, Window},
};
use serde::Deserialize;
use serde_json::{json, Value};

use ash_macros::system;

use crate::remote::common::params::{invalid_params, parse_params, res, res_mut};
use crate::scene::{
    execute_scene_pick, InstanceLedger, LastScenePick, PickClickSettings, ScenePickOutcome,
    ScenePickRequest, SelectedEntity, SelectionSource, CLICK_DRAG_THRESHOLD_RANGE,
};

fn entity_name(world: &World, entity: Entity) -> Option<String> {
    world
        .get_entity(entity)
        .ok()
        .and_then(|er| er.get::<Name>().map(|n| n.as_str().to_owned()))
}

fn outcome_to_json(world: &World, o: &ScenePickOutcome) -> Value {
    json!({
        "hit": o.hit,
        "method": o.method.as_str(),
        "entity": o.entity.map(|e| e.to_string()),
        "entity_bits": o.entity.map(Entity::to_bits),
        "entity_name": o.entity.and_then(|e| entity_name(world, e)),
        "light_slot": o.light_slot,
        "instance_slot": o.instance_slot,
        "distance": o.distance,
        "world_pos": o.world_pos.map(|p| [p.x, p.y, p.z]),
        "screen_pos_logical": [o.screen_pos_logical.x, o.screen_pos_logical.y],
        "viewport_logical": [o.viewport_logical.x, o.viewport_logical.y],
    })
}

fn selection_snapshot_json(world: &World) -> Value {
    let selected = world.get_resource::<SelectedEntity>().cloned().unwrap_or_default();
    let settings = world
        .get_resource::<PickClickSettings>()
        .copied()
        .unwrap_or_default();
    let last_pick = world.get_resource::<LastScenePick>().cloned().unwrap_or_default();
    let entity = selected.entity();
    let instance_slot = entity.and_then(|e| {
        world
            .get_resource::<InstanceLedger>()
            .and_then(|l| l.row(e))
            .and_then(|r| r.instance_slot)
    });
    json!({
        "entity": entity.map(|e| e.to_string()),
        "entity_bits": entity.map(Entity::to_bits),
        "entity_name": entity.and_then(|e| entity_name(world, e)),
        "light_slot": selected.light_slot(),
        "instance_slot": instance_slot,
        "generation": selected.generation(),
        "source": selected.source().as_str(),
        "viewport_pick_seq": selected.viewport_pick_seq(),
        "settings": {
            "max_click_drag_px": settings.max_click_drag_px,
            "auto_switch_entity_tree": settings.auto_switch_entity_tree,
        },
        "pick_count": last_pick.pick_count,
        "last_pick": last_pick.outcome.as_ref().map(|o| outcome_to_json(world, o)),
    })
}

fn default_true() -> bool {
    true
}

/// `ash_renderer/pick_at` 参数：支持逻辑像素 `(x, y)` 或归一化视口坐标 `(u, v) ∈ [0, 1]`。
#[derive(Deserialize)]
struct PickAtParams {
    x: Option<f32>,
    y: Option<f32>,
    u: Option<f32>,
    v: Option<f32>,
    #[serde(default = "default_true")]
    apply: bool,
    #[serde(default)]
    force_cpu: bool,
}

fn resolve_pick_screen_pos(p: &PickAtParams, viewport: Vec2) -> Result<Vec2, BrpError> {
    match (p.x, p.y, p.u, p.v) {
        (Some(x), Some(y), None, None) => {
            if !x.is_finite() || !y.is_finite() {
                return Err(invalid_params("x/y 必须是有限数"));
            }
            if x < 0.0 || y < 0.0 || x > viewport.x || y > viewport.y {
                return Err(invalid_params(format!(
                    "逻辑坐标 ({x:.1}, {y:.1}) 超出当前窗口视口 ({:.1}×{:.1})",
                    viewport.x, viewport.y
                )));
            }
            Ok(Vec2::new(x, y))
        }
        (None, None, Some(u), Some(v)) => {
            if !u.is_finite() || !v.is_finite() || !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v)
            {
                return Err(invalid_params("u/v 须在 [0.0, 1.0] 范围内"));
            }
            Ok(Vec2::new(u * viewport.x, v * viewport.y))
        }
        _ => Err(invalid_params(
            "需要提供逻辑像素 (x, y) 或归一化坐标 (u, v) 二选一",
        )),
    }
}

/// `ash_renderer/pick_at`：按屏幕坐标执行一次场景精确拾取并立即返回命中结果（不碰真实鼠标）。
#[system]
pub(crate) fn pick_at(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: PickAtParams = parse_params(
        params,
        "params 缺失：需要 (x, y) 逻辑像素或 (u, v) 归一化坐标",
    )?;
    let viewport = {
        let mut q = world.query_filtered::<&Window, With<PrimaryWindow>>();
        let window = q
            .single(world)
            .map_err(|_| BrpError::component_error("World 里没有主窗口（PrimaryWindow）"))?;
        Vec2::new(window.width(), window.height())
    };
    if viewport.x <= 0.0 || viewport.y <= 0.0 {
        return Err(BrpError::component_error("主窗口当前最小化或尺寸为零"));
    }
    let screen_pos = resolve_pick_screen_pos(&p, viewport)?;
    let req = ScenePickRequest {
        screen_pos_logical: screen_pos,
        viewport_logical: viewport,
        source: SelectionSource::ViewportPick,
        force_cpu: p.force_cpu,
    };
    let outcome = execute_scene_pick(world, req, p.apply)
        .map_err(BrpError::component_error)?;
    let mut json_val = outcome_to_json(world, &outcome);
    if let Some(obj) = json_val.as_object_mut() {
        obj.insert("applied".to_owned(), json!(p.apply));
    }
    Ok(json_val)
}

/// `ash_renderer/selection_get`：只读查询当前选中实体/光源槽号、点选设置与最近一次拾取报告。
#[system]
pub(crate) fn selection_get(In(_params): In<Option<Value>>, world: &mut World) -> BrpResult {
    Ok(selection_snapshot_json(world))
}

/// `ash_renderer/selection_set` 参数：按实体号（兼容 `"4v1"` 与 `u64` 位）/光源槽号选中、清空选中或更新点选联动设置。
#[derive(Deserialize, Default)]
struct SelectionSetParams {
    entity: Option<Entity>,
    light_slot: Option<u32>,
    #[serde(default)]
    clear: bool,
    max_click_drag_px: Option<f32>,
    auto_switch_entity_tree: Option<bool>,
}

/// `ash_renderer/selection_set`：修改当前选中对象或点选设置（与 3D 点击和实体树同源）。
#[system]
pub(crate) fn selection_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let p: SelectionSetParams = match params {
        Some(v) => parse_params(Some(v), "params 格式无效")?,
        None => return Err(invalid_params("至少需要提供一项操作或设置字段")),
    };
    if p.clear && (p.entity.is_some() || p.light_slot.is_some()) {
        return Err(invalid_params("clear=true 不得与 entity / light_slot 同时指定"));
    }
    if let Some(px) = p.max_click_drag_px
        && (!px.is_finite() || !CLICK_DRAG_THRESHOLD_RANGE.contains(&px))
    {
        return Err(invalid_params(format!(
            "max_click_drag_px 须在 {:?} 之间",
            CLICK_DRAG_THRESHOLD_RANGE
        )));
    }
    if let Some(entity) = p.entity {
        if world.get_entity(entity).is_err() {
            return Err(BrpError::entity_not_found(entity));
        }
        res_mut::<SelectedEntity>(world)?.select_entity(
            entity,
            p.light_slot,
            SelectionSource::Remote,
        );
    } else if let Some(slot) = p.light_slot {
        res_mut::<SelectedEntity>(world)?.select_light_slot(slot, SelectionSource::Remote);
    } else if p.clear {
        res_mut::<SelectedEntity>(world)?.clear(SelectionSource::Remote);
    }
    if p.max_click_drag_px.is_some() || p.auto_switch_entity_tree.is_some() {
        let mut settings = res_mut::<PickClickSettings>(world)?;
        if let Some(px) = p.max_click_drag_px {
            settings.max_click_drag_px = px;
        }
        if let Some(auto) = p.auto_switch_entity_tree {
            settings.auto_switch_entity_tree = auto;
        }
        settings.clamp_all();
    }
    // 确认资源存在
    let _ = res::<SelectedEntity>(world)?;
    Ok(selection_snapshot_json(world))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_pick_screen_pos_validates_logical_and_uv() {
        let vp = Vec2::new(1600.0, 900.0);
        let p_xy = PickAtParams {
            x: Some(400.0),
            y: Some(225.0),
            u: None,
            v: None,
            apply: true,
            force_cpu: false,
        };
        assert_eq!(resolve_pick_screen_pos(&p_xy, vp).unwrap(), Vec2::new(400.0, 225.0));

        let p_uv = PickAtParams {
            x: None,
            y: None,
            u: Some(0.5),
            v: Some(0.25),
            apply: true,
            force_cpu: false,
        };
        assert_eq!(resolve_pick_screen_pos(&p_uv, vp).unwrap(), Vec2::new(800.0, 225.0));

        let p_oob = PickAtParams {
            x: Some(1700.0),
            y: Some(100.0),
            u: None,
            v: None,
            apply: true,
            force_cpu: false,
        };
        assert!(resolve_pick_screen_pos(&p_oob, vp).is_err());

        let p_mixed = PickAtParams {
            x: Some(10.0),
            y: Some(10.0),
            u: Some(0.5),
            v: Some(0.5),
            apply: true,
            force_cpu: false,
        };
        assert!(resolve_pick_screen_pos(&p_mixed, vp).is_err());
    }
}
