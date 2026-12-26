//! `ash_renderer/scene_tree` 查询处理：
//! - 无参或空对象 `{}` 返回完整嵌套树 `{ generation, relevant, total, roots }`；
//! - 带参数时启用版本缓存（`if_none_match_gen`）、按父懒展开（`parent` / `lazy`）、
//!   服务端名称与分类筛选（`query` / `filter` / `offset` / `limit`）以及 3D 点选祖先链（`ancestors_of`）。

use bevy::prelude::*;
use bevy_remote::{BrpError, BrpResult};
use serde::Deserialize;
use serde_json::{json, Value};

use ash_scene::{SceneLightKind, SceneTreeCache, SceneTreeFilter, SceneTreeIndex, TREE_MAX_DEPTH};

use crate::common::params::{invalid_params, parse_params};

#[derive(Deserialize, Default)]
struct SceneTreeParams {
    /// 客户端已持有的树版本号；与当前一致时直接秒返 `unchanged: true`。
    #[serde(default)]
    if_none_match_gen: Option<u64>,
    /// 懒展开目标父实体；与 `lazy: true` 配合按单层返回直接子节点。
    #[serde(default)]
    parent: Option<Entity>,
    /// 显式请求懒展开（当 `parent` 为空时返回顶层根节点单层列表，不递归整树）。
    #[serde(default)]
    lazy: bool,
    /// 服务端关键词搜索（匹配名称或 `#编号`）。
    #[serde(default)]
    query: Option<String>,
    /// 分类筛选：`all` / `mesh` / `light` / `emissive` / `camera`。
    #[serde(default)]
    filter: Option<String>,
    /// 分页偏移（默认 0）。
    #[serde(default)]
    offset: Option<usize>,
    /// 分页大小（默认 200，最大 2000）。
    #[serde(default)]
    limit: Option<usize>,
    /// 查询目标实体的完整祖先路径（供 3D 点选自动展开并滚动定位）。
    #[serde(default)]
    ancestors_of: Option<Entity>,
}

fn light_kind_str(kind: Option<SceneLightKind>) -> Option<&'static str> {
    kind.map(|k| match k {
        SceneLightKind::Directional => "directional",
        SceneLightKind::Point => "point",
        SceneLightKind::Spot => "spot",
    })
}

fn flat_node_json(entity: Entity, cache: &SceneTreeCache, include_ancestors: bool) -> Option<Value> {
    let node = cache.index().nodes.get(&entity)?;
    let parent = cache.parent_of(entity);
    let child_count = cache.relevant_child_count(entity);
    let mut obj = json!({
        "entity": entity.to_string(),
        "entity_bits": entity.to_bits(),
        "label": node.label,
        "parent": parent.map(|p| p.to_string()),
        "parent_bits": parent.map(Entity::to_bits),
        "has_children": child_count > 0,
        "child_count": child_count,
        "has_mesh": node.has_mesh,
        "has_camera": node.has_camera,
        "light_kind": light_kind_str(node.light_kind),
        "is_emissive": cache.is_emissive(entity),
        "depth": cache.depth_of(entity),
    });
    if include_ancestors {
        let ancestors: Vec<String> = cache
            .ancestors_of(entity)
            .into_iter()
            .map(|e| e.to_string())
            .collect();
        obj["ancestors"] = json!(ancestors);
    }
    Some(obj)
}

fn legacy_tree_node_json(entity: Entity, index: &SceneTreeIndex, depth: usize) -> BrpResult {
    if depth > TREE_MAX_DEPTH {
        return Err(BrpError::internal(format!(
            "scene_tree 层级超过深度上限 {TREE_MAX_DEPTH}（病态深树拒绝序列化）"
        )));
    }
    let node = index
        .nodes
        .get(&entity)
        .ok_or_else(|| BrpError::internal(format!("scene_tree 索引缺实体 {entity}——状态矛盾")))?;
    let children: Vec<Value> = node
        .children
        .iter()
        .filter(|c| index.nodes.contains_key(*c))
        .map(|c| legacy_tree_node_json(*c, index, depth + 1))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({
        "entity": entity.to_string(),
        "label": node.label,
        "children": children,
    }))
}

fn is_empty_params(params: &Option<Value>) -> bool {
    match params {
        None | Some(Value::Null) => true,
        Some(Value::Object(map)) => map.is_empty(),
        _ => false,
    }
}

/// 执行 `ash_renderer/scene_tree` 查询（支持全树、版本缓存、懒展开、搜索筛选与祖先链）。
pub(crate) fn handle_scene_tree(params: Option<Value>, world: &mut World) -> BrpResult {
    SceneTreeCache::ensure_fresh(world);

    // 无参或空对象：返回完整嵌套树结构。
    if is_empty_params(&params) {
        let cache = world.resource::<SceneTreeCache>();
        let index = cache.index();
        let tree: Vec<Value> = index
            .roots
            .iter()
            .map(|r| legacy_tree_node_json(*r, index, 0))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(json!({
            "generation": cache.generation(),
            "relevant": index.nodes.len(),
            "total": index.total,
            "roots": tree,
        }));
    }

    let p: SceneTreeParams = parse_params(params, "scene_tree params 格式无效")?;
    let filter = match p.filter.as_deref() {
        Some(raw) => SceneTreeFilter::parse(raw)
            .ok_or_else(|| invalid_params(format!("未知 filter: {raw}（支持 all/mesh/light/emissive/camera）")))?,
        None => SceneTreeFilter::All,
    };

    let cache = world.resource::<SceneTreeCache>();
    let generation = cache.generation();
    let relevant = cache.index().nodes.len();
    let total = cache.index().total;

    if p.if_none_match_gen == Some(generation)
        && p.parent.is_none()
        && p.ancestors_of.is_none()
        && p.offset.unwrap_or(0) == 0
        && p.query.as_deref().unwrap_or("").trim().is_empty()
        && filter == SceneTreeFilter::All
    {
        return Ok(json!({
            "unchanged": true,
            "generation": generation,
            "relevant": relevant,
            "total": total,
        }));
    }

    // 1. 祖先链查询（3D 点选自动展开定位）
    if let Some(target) = p.ancestors_of {
        let exists = cache.index().nodes.contains_key(&target);
        let ancestors = if exists {
            cache.ancestors_of(target)
        } else {
            Vec::new()
        };
        let mut path = ancestors.clone();
        if exists {
            path.push(target);
        }
        let path_nodes: Vec<Value> = path
            .iter()
            .filter_map(|&e| flat_node_json(e, cache, false))
            .collect();
        return Ok(json!({
            "mode": "ancestors",
            "generation": generation,
            "relevant": relevant,
            "total": total,
            "target": target.to_string(),
            "target_bits": target.to_bits(),
            "exists": exists,
            "ancestors": ancestors.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "ancestors_bits": ancestors.iter().map(|e| e.to_bits()).collect::<Vec<_>>(),
            "path": path_nodes,
        }));
    }

    let offset = p.offset.unwrap_or(0);
    let limit = p.limit.unwrap_or(200).clamp(1, 2000);

    // 2. 服务端关键词搜索或分类筛选
    let query_str = p.query.as_deref().unwrap_or("").trim();
    if !query_str.is_empty() || filter != SceneTreeFilter::All {
        let matched = cache.search(query_str, filter);
        let matched_total = matched.len();
        let page: Vec<Value> = matched
            .into_iter()
            .skip(offset)
            .take(limit)
            .filter_map(|e| flat_node_json(e, cache, true))
            .collect();
        return Ok(json!({
            "mode": "search",
            "generation": generation,
            "relevant": relevant,
            "total": total,
            "query": query_str,
            "filter": filter.as_str(),
            "matched": matched_total,
            "offset": offset,
            "limit": limit,
            "has_more": offset.saturating_add(page.len()) < matched_total,
            "items": page,
        }));
    }

    // 3. 按父节点单层懒展开（parent=None 时返回顶层根节点列表，覆盖仅传未命中 if_none_match_gen 的场景）
    let target_parent = if p.lazy || p.parent.is_some() || p.offset.is_some() || p.limit.is_some() {
        p.parent
    } else {
        None
    };
    let children = cache.children_of(target_parent);
    let total_children = children.len();
    let page: Vec<Value> = children
        .into_iter()
        .skip(offset)
        .take(limit)
        .filter_map(|e| flat_node_json(e, cache, false))
        .collect();
    Ok(json!({
        "mode": "children",
        "unchanged": false,
        "generation": generation,
        "relevant": relevant,
        "total": total,
        "parent": target_parent.map(|e| e.to_string()),
        "parent_bits": target_parent.map(Entity::to_bits),
        "children_total": total_children,
        "offset": offset,
        "limit": limit,
        "has_more": offset.saturating_add(page.len()) < total_children,
        "items": page,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_legacy_lazy_search_ancestors_and_etag() {
        let mut world = World::new();
        let root = world.spawn(Name::new("SceneRoot")).id();
        let child = world
            .spawn((Name::new("HeroLamp"), PointLight::default(), ChildOf(root)))
            .id();

        let legacy = handle_scene_tree(None, &mut world).unwrap();
        assert_eq!(legacy["roots"].as_array().unwrap().len(), 1);
        assert_eq!(legacy["roots"][0]["children"].as_array().unwrap().len(), 1);
        let tree_gen = legacy["generation"].as_u64().unwrap();

        let not_mod =
            handle_scene_tree(Some(json!({ "if_none_match_gen": tree_gen })), &mut world).unwrap();
        assert_eq!(not_mod["unchanged"], true);

        // offset > 0 翻页请求不得被 if_none_match_gen 短路吞掉。
        let _root2 = world.spawn(Name::new("SecondRoot")).id();
        world.resource_mut::<SceneTreeCache>().mark_dirty();
        let fresh =
            handle_scene_tree(Some(json!({ "lazy": true, "limit": 1 })), &mut world).unwrap();
        let cur_gen = fresh["generation"].as_u64().unwrap();
        let page2 = handle_scene_tree(
            Some(json!({ "lazy": true, "offset": 1, "limit": 1, "if_none_match_gen": cur_gen })),
            &mut world,
        )
        .unwrap();
        assert_eq!(page2["mode"], "children");
        assert_eq!(page2["unchanged"], false);
        assert_eq!(page2["items"].as_array().unwrap().len(), 1);
        assert!(page2.get("parent_bits").is_some());

        let lazy_roots = handle_scene_tree(Some(json!({ "lazy": true })), &mut world).unwrap();
        assert_eq!(lazy_roots["mode"], "children");
        assert_eq!(lazy_roots["items"].as_array().unwrap().len(), 2);

        let search = handle_scene_tree(
            Some(json!({ "query": "hero", "filter": "light" })),
            &mut world,
        )
        .unwrap();
        assert_eq!(search["matched"], 1);
        assert_eq!(search["items"][0]["entity"], child.to_string());

        let anc = handle_scene_tree(Some(json!({ "ancestors_of": child })), &mut world).unwrap();
        assert_eq!(anc["exists"], true);
        assert_eq!(anc["ancestors"].as_array().unwrap().len(), 1);
        assert_eq!(anc["ancestors"][0], root.to_string());
    }
}
