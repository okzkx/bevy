---
schema: agy-steps/v1
kind: segment
step: 18
id: "18.2"
title: 大场景增量实体树属性检视与按需贴图缩略图接口
status: completed
status_label: 收官
summary: 将增量层级树缓存下沉至 ash_scene 升级 scene_tree 支持版本缓存、懒展开、服务端搜索与祖先链（旧无参 100% 兼容），新增 entity_details 实体/光源属性与反射组件快照，以及按 AssetId 懒取 64×64 PNG 缩略图与负缓存的 texture_thumbnail 接口
updated_at: "2026-12-21"
plan_doc: ../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md
tasks:
  - id: "18.2.1"
    title: 下沉增量层级树缓存至 ash_scene 并升级 scene_tree 支持懒展开与搜索
    status: completed
    commit: dba06d527
  - id: "18.2.2"
    title: 新增 entity_details 实体/光源/材质/GPU/反射组件属性接口
    status: completed
    commit: 2464a0a12
  - id: "18.2.3"
    title: 下沉 64×64 缩略图与负缓存并新增 texture_thumbnail PNG Base64 接口
    status: completed
    commit: ec5be5c73
---

# 18.2：大场景增量实体树、属性检视与按需贴图缩略图接口

> 状态：**✅ 收官** ｜ 所属步骤：[步骤 18 README](../README.md) ｜ 施工计划：[四段拆解施工计划](../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md)

## 计划

把原本私有在 `ash_overlay` 中的增量实体树索引、实体属性快照和 64×64 贴图缩略图（含 BCn 负缓存）下沉为纯数据公共设施，治住万级实体大场景的远程序列化尖刺。

## 任务与记录

| 小步 | 做什么 | 提交 | 状态 |
|---|---|---|---|
| `18.2.1` | 在 `ash_scene` 落地 `SceneTreeCache`（脏观测器 + `generation`），升级 `scene_tree` 支持 `if_none_match_gen` / 单层懒展开 / 服务端搜索筛选 / `ancestors_of` 并保留旧无参全树兼容，同步对接 `editor_snapshot.versions.tree_gen` | `dba06d527` | ✅ 完成 |
| `18.2.2` | 新增 `ash_renderer/entity_details` 返回名称、子树可绘数、本地/世界 Transform、材质卡、光源卡、贴图槽位（带 `asset_id`）、GPU 三段资源与 Reflect 组件字段 | `2464a0a12` | ✅ 完成 |
| `18.2.3` | 在 `ash_scene` 落地纯数据 `TextureThumbnailCache`（64×64 降采样 + BCn 负缓存 + 零额外依赖 PNG/Base64 编码），新增 `ash_renderer/texture_thumbnail` | `ec5be5c73` | ✅ 完成 |

## 结果

本段已全部完成并通过验证：
- **BRP 自定义方法增至 116 项**（既有 107 接口零破坏）：升级 `scene_tree`，新增 `entity_details` 与 `texture_thumbnail`，`ash_scene`/`ash_remote` 严格保持零 `ash::vk`、零 `egui` 依赖。
- **实测验收**：`ash_scene` 85/85、`ash_remote` 13/13、`ash_renderer`（含全部跨包依赖与 700 行红线守卫）61/61 单测全绿，`cargo clippy -p ash_remote --all-targets --no-deps -- -D warnings` 零告警。
