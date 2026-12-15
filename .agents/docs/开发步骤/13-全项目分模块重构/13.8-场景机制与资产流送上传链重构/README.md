# 13.8 场景机制与资产流送上传链重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.8` 的任务面板与施工计划。

**一句话说明**：本段全面重构场景机制层 `scene/`（35 文件）与资产流送/上传/绘制列表链路 `driver/{assets,upload,drawlist}/`（15 文件）：根治 11 项 P0/P1 实抓缺陷（含 `blas_addresses` 跨帧双槽写读竞态、`residency` 视锥淘汰反写/LOD 冷却绕过/静门控漏量、`prepare` `image_spec` 顺序倒置、`row_scan` 双去重、`asset_readiness` 失败双计取消、`camera_guard` 晚一帧且误杀子树、`material_hook` 缺容器打 `info!`、编辑操作 5 处 `world.resource_mut` panic 与部分写、相机失焦永久锁死 Remote）；将 `spawn_lod_ladder` 迁入 `generation/` 打破 `scene/mechanism` 三目录循环依赖，拆解 1,025 行 `residency.rs` 与 `interaction/`，根除 `bcn_cache` 5 处 `.expect()` 与 `bcn` `unreachable!`，消除 O(N²)/O(K×N) 热点并收窄 `scene/mod.rs` 对外门面；本段不改变流送策略、BCn 格式与 12.2 相机操控手感。

**当前状态：⬜ 已立案（2026-12-15，纯文档未开工）**

## 前置闸门

- [ ] `13.1 公共底座` 与 `13.2 常驻资源池` 已收官（依赖 `common::bytes` LE 读取器、`OnceLog`、`InstanceTable` 稳定 API）。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.8.1 | 修复流送/上传/绘制列表 P0/P1 竞态与逻辑缺陷（S4-1～S4-7） | `driver/{drawlist,upload,assets}/`、`scene/mechanism/assets/residency.rs`、`lod_groups.rs`、`world_asset.rs` | `blas_addresses` 改按单槽 `write_blas_addresses_slot` + 每槽代号（闭 P0 竞态 S4-1）；修 `residency` `eject_meshes_over_budget:623` 排序反转（S4-2）、LOD 1..3 冷却绕过（S4-3）、`TickGateKey` 补齐驻留字节/变换/移除/LOD 代号（S4-4）、`lod_levels_resident:708`、`run_if` 守卫与 0 预算早退；修 `prepare.rs:75-114` 先 `image_spec` 后 `bcn_direct` 去重 `has_alpha`（S4-5）、`row_scan.rs:89` 合并去重集（S4-6）、`asset_readiness.rs:70` 失败清 `pending_*`（S4-7）、`reclaim.rs:100` 仅 `mesh_reclaimed>0` 标 `blas_dirty`、`lod_groups.rs:47-60` 清旧映射与不变跳代号、`world_asset.rs:45-61` 非法 `--scene` 回退 `SPONZA` | 待施工 |
| 13.8.2 | 修复宿主、场景编辑、生成与 12.2 交互缺陷 | `scene/mechanism/{host,editing,generation,interaction}/` | `camera_guard` 移至 `SpawnScene`/`PostUpdate` 且仅移除相机组件不 `despawn` 子树；`material_hook:110` 缺容器降 `warn`/`debug`；`visibility_exempt:28-32` 合 3 次 remove 为 1 次元组；`asset_ops:269` 拒签 `Rgba8Snorm`/`Sint` + 预检有限值与 handle + 合 3 次 `write_asset` + 原地 `attribute_mut`；`object_ops:109` 原子 `replace_handles`；清 5 处 `world.resource_mut` panic；`scene_gen:75` 拒 `NaN`/`Inf` 与修重复 `SceneChunk.id`/单步 `ChildOf(root)`；`test_entities` 规范化 `MaterialKey` + `TestShapeParams`（消 11 参 `expect`）；修失焦 `RemoteMouseFeed::held` 永久锁死、`DragSession` 门控 `window.focused`、`camera_control:469` 过期 `allow_remote`、`light_control:119` 补 `With<CameraOrbit>`、替换 `Local<bool>` 为 `OnceLog`、消 `camera_control:107` `too_many_arguments` | 待施工 |
| 13.8.3 | 打破 `scene/mechanism` 三目录循环、拆大文件与清 `bcn` 逃生口 | `scene/mechanism/{assets,generation,editing,interaction}/`、`driver/upload/{bcn,bcn_cache}.rs` | `spawn_lod_ladder` 从 `assets/lod_groups.rs` 迁至 `generation/lod_ladder.rs` 彻底断环；1,025 行 `residency.rs` 拆为 `residency/{mod,residency_settings,residency_stats,lod_demand,planner}.rs`；拆分 `interaction/`（5 文件）、`scene_chunk.rs`、`scene_op_error.rs`；`bcn.rs:206` 封闭 `BcnEncoder` 消 `unreachable!` + 修 `:152` `.max(1)` 与 0 维守卫；`bcn_cache.rs:112-119` 用 `13.1` LE 读取器消 5× `.expect()` + 补 `%4==0` 校验与 `.tmp` 清理 | 待施工 |
| 13.8.4 | 消除 O(N²)/O(K×N) 上传热路径瓶颈并收窄 `scene/mod.rs` 门面 | `driver/upload/`、`driver/assets/`、`scene/mod.rs`、`scene_tree.rs` | `AssemblyCache::update` `old==new` 短路；清 `batch.rs:236` O(N²) 与 `batch.rs:271`/`reclaim.rs:77,81` O(K×N)；`asset_events.rs:296` 早退剔除 `retirements` 并联动 `LodGroups::base_of`；单 5 槽材质列表 + `LodGroups::anchor_of`；`instance_rings` 栈数组 `[0u8; LOD_TABLE_STRIDE]` 与复用 scratch；`scene_tree` 改 `Has<T>` 与 `&str` role；收窄 `scene/mod.rs` 仅 12 个 `*Plugin` 为 `pub`，其余 `pub(crate)`（修 9 个不可命名返回类型） | 待施工 |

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
