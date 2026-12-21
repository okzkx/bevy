---
schema: agy-steps/v1
kind: segment
step: 18
id: "18.2"
title: 大场景增量实体树属性检视与按需贴图缩略图接口
status: in_progress
status_label: 施工中
summary: 将增量层级树缓存下沉至 ash_scene 升级 scene_tree 支持版本缓存、懒展开、服务端搜索与祖先链（旧无参 100% 兼容），新增 entity_details 实体/光源属性与反射组件快照，以及按 AssetId 懒取 64×64 PNG 缩略图与负缓存的 texture_thumbnail 接口
updated_at: "2026-12-21"
plan_doc: ../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md
tasks:
  - id: "18.2.1"
    title: 下沉增量层级树缓存至 ash_scene 并升级 scene_tree 支持懒展开与搜索
    status: in_progress
  - id: "18.2.2"
    title: 新增 entity_details 实体/光源/材质/GPU/反射组件属性接口
    status: pending
  - id: "18.2.3"
    title: 下沉 64×64 缩略图与负缓存并新增 texture_thumbnail PNG Base64 接口
    status: pending
---

# 18.2：大场景增量实体树、属性检视与按需贴图缩略图接口

> 状态：**🔄 施工中** ｜ 所属步骤：[步骤 18 README](../README.md) ｜ 施工计划：[四段拆解施工计划](../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md)

## 计划

把原本私有在 `ash_overlay` 中的增量实体树索引、实体属性快照和 64×64 贴图缩略图（含 BCn 负缓存）下沉为纯数据公共设施，治住万级实体（如 `Zero Day` 16,260 实体）的远程序列化尖刺：

- `18.2.1`：在 `ash_scene` 落地 `SceneTreeCache`（脏观察器 + `generation` 版本号 + 祖先链/懒展开/服务端搜索），升级 `ash_renderer/scene_tree` 兼容旧无参全树并支持 `if_none_match_gen`/`parent`/`lazy`/`query`/`filter`/`offset`/`limit`/`ancestors_of`，同时将 `editor_snapshot.versions.tree_gen` 对接真实代数。
- `18.2.2`：新增 `ash_renderer/entity_details`（支持按 `entity` 或 `light_slot` 或默认当前选区查询），一次返回基础元信息、本地/世界 Transform、材质卡、光源卡、贴图槽清单（含 `asset_id`）、GPU 三段资源快照与已注册 Reflect 组件字段。
- `18.2.3`：在 `ash_scene` 落地纯数据 `TextureThumbnailCache`（64×64 4×4 均值降采样 + 负缓存 + 零额外依赖 PNG/Base64 编码），新增 `ash_renderer/texture_thumbnail` 按 `asset_id` 懒取轻量缩略图。

## 任务与记录

| 小步 | 做什么 | 提交 | 状态 |
|---|---|---|---|
| `18.2.1` | 下沉增量层级树缓存并升级 `scene_tree` | 待提交 | 🔄 进行中 |
| `18.2.2` | 新增 `entity_details` 实体属性快照接口 | 待提交 | ⬜ 待开工 |
| `18.2.3` | 下沉 64×64 缩略图缓存并新增 `texture_thumbnail` | 待提交 | ⬜ 待开工 |

## 结果

施工中。
