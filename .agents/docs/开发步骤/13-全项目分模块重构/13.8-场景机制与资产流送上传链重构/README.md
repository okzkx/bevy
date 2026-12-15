# 13.8 场景机制与资产流送上传链重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.8` 的任务面板与施工计划。

**一句话说明**：本段全面重构场景机制层 `scene/`（35 文件）与资产流送/上传/绘制列表链路 `driver/{assets,upload,drawlist}/`（15 文件）：根治 11 项 P0/P1 实抓缺陷（含 `blas_addresses` 跨帧双槽写读竞态、`residency` 视锥淘汰反写/LOD 冷却绕过/静门控漏量、`prepare` `image_spec` 顺序倒置、`row_scan` 双去重、`asset_readiness` 失败双计取消、`camera_guard` 晚一帧且误杀子树、`material_hook` 缺容器打 `info!`、编辑操作 5 处 `world.resource_mut` panic 与部分写、相机失焦永久锁死 Remote）；将 `spawn_lod_ladder` 迁入 `generation/` 打破 `scene/mechanism` 三目录循环依赖，拆解 1,025 行 `residency.rs` 与 `interaction/`，根除 `bcn_cache` 5 处 `.expect()` 与 `bcn` `unreachable!`，消除 O(N²)/O(K×N) 热点并收窄 `scene/mod.rs` 对外门面；本段不改变流送策略、BCn 格式与 12.2 相机操控手感。

**当前状态：✅ 收官（2026-12-15，分支 `goal/13.8`；4 笔代码提交 + 双场景与全功能 Release 核销全过）**

## 前置闸门

- [x] `13.1 公共底座` 与 `13.2 常驻资源池` 已收官（依赖 `common::bytes` LE 读取器、`OnceLog`、`InstanceTable` 稳定 API）。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线核销） | 状态 |
|---|---|---|---|---|
| 13.8.1 | 修复流送/上传/绘制列表 P0/P1 竞态与逻辑缺陷（S4-1～S4-7） | `driver/{drawlist,upload,assets}/`、`scene/mechanism/assets/residency/`、`lod_groups.rs`、`world_asset.rs` | `write_blas_addresses_slot` + 每槽 `(blas_gen, lod_gen)` 闭 P0 竞态；修 `eject_meshes_over_budget` 反写、LOD 1..3 逐档冷却、`TickGateKey` 5 项、`lod_levels_resident`、`run_if`、`image_pass` 0 预算早退、`prepare` 先 `image_spec` 后 `bcn_direct` 去重 `has_alpha`、`row_scan` 单集 `mesh_seen`、`asset_readiness` 失败清 `pending_*`、`reclaim` 仅 `mesh_reclaimed>0` 标脏、`LodGroups` 清旧反查与不变跳代号、`world_asset` 非法 `--scene` 回退（[记录](13.8.1-流送上传与绘制列表缺陷修复.md)） | ✅ 完成 |
| 13.8.2 | 修复宿主、场景编辑、生成与 12.2 交互缺陷 | `scene/mechanism/{host,editing,generation,interaction}/` | `camera_guard` 迁 `SpawnScene` 且保留子树；`material_hook` 缺容器打 `warn!`；`visibility_exempt` 单次元组移除；`asset_ops` 拒有符号格式/非有限值、合并单次材质写与原地缩放；`object_ops` 原子换柄并清零 5+ 处裸 `resource_mut` panic；`scene_gen` 拒 `NaN`/`Inf`、唯一 `SceneChunk.id`、单步 `ChildOf(root)`；`test_entities` 规范化 `MaterialKey` + `TestShapeParams`；修失焦同步复位 `ButtonInput`/`RemoteMouseFeed::held`、`DragSession` `window.focused` 门控、刷新 `allow_remote`、`light_control` `With<CameraOrbit>`、`OnceLog` + `SystemParam`（[记录](13.8.2-宿主编辑生成与交互缺陷修复.md)） | ✅ 完成 |
| 13.8.3 | 打破 `scene/mechanism` 三目录循环、拆大文件与清 `bcn` 逃生口 | `scene/mechanism/{assets,generation,editing,interaction}/`、`driver/assets/{bcn,bcn_cache}.rs` | `spawn_lod_ladder` 迁至 `generation/lod_ladder.rs`，`assets/` 对 `generation`/`editing` 0 引用；`residency.rs` 拆 6 文件均 `< 350` 行；拆 `interaction/` 7 文件、`scene_chunk.rs`、`scene_op_error.rs`；`bcn.rs` 封闭 `BcnEncoder` 消 `unreachable!` + `.max(1)` + 0 维守卫；`bcn_cache.rs` 改用 LE 读取消 5× `.expect()` + `%4==0` 与 `.tmp` 清理（[记录](13.8.3-断环拆大文件与bcn逃生口清零.md)） | ✅ 完成 |
| 13.8.4 | 消除 O(N²)/O(K×N) 上传热路径瓶颈并收窄 `scene/mod.rs` 门面 | `driver/{upload,drawlist,render_loop}/`、`scene/mechanism/assets/`、`scene_tree.rs`、`scene/mod.rs` | `AssemblyCache` `old==next` 短路；`batch`/`reclaim` 消 O(N²)/O(K×N)；`asset_events` 剔除 `retirements` 并联动 `LodGroups::base_of`；单五槽 `material_texture_handles` + `LodGroups::anchor_of`；`instance_rings` 栈数组与复用 scratch；`scene_tree` `Has<T>` + `&str`；`scene/mod.rs` 仅 12 `*Plugin` `pub`；300/300 单测与双场景 release 0 VUID 核销（[记录](13.8.4-热路径优化门面收窄与验收.md)） | ✅ 完成 |

## 判定线草案摘要

1. `scene/mechanism` 依赖图严格无环（`assets` 不再依赖 `generation`/`editing`），静态检查验证通过。
2. S4-1～S4-7、宿主/编辑/交互/BCn 全部 P0/P1 缺陷均补齐针对性单元测试并通过；零生产 `.expect()`、`unreachable!` 与 `world.resource_mut` panic。
3. 12.2 相机双源仲裁 + 失焦恢复、资产热重载、LOD 阶梯、显存预算驻留与 BCn 磁盘缓存全套回归脚本全绿。
4. `scene/mod.rs` 门面收窄达标，零不可命名 `pub` 返回类型，`cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿。

## 边界

- 不改变大世界显存预算驻留策略语义、BC1/3/4/5/7 编码质量参数与 `.bcn` v2 文件头格式（保持已有缓存兼容）。
- 不做材质缺席白模替身（F28）或角色漫游系统（外置条目 12–16）。
- 不改写 `remote/edit/` 调用侧整体架构（仅确保编译兼容，滞留 `scene` 逻辑下沉在 `13.10` 收口）。

## 材料

- [施工计划：场景机制与资产流送上传链重构](施工计划：场景机制与资产流送上传链重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[System 错误处理规范](../../../../rules/System错误处理规范.md)
