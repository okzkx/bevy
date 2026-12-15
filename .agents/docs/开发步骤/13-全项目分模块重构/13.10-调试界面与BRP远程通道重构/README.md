# 13.10 调试界面与 BRP 远程通道重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.10` 的任务面板与施工计划。

**一句话说明**：本段同步重构两大顶层交互出口——egui 调试界面 `overlay/`（27 文件）与 BRP 远程通道 `remote/`（35 文件）：在 `overlay/` 逐一根治全量审计抓出的 **B1～B6** 六大真实缺陷（TOD 滑杆量纲/范围错、停在 `Camera`/`DirectLight` 页触发 `light_gizmo_changed()` 每帧死循环重跑、`paint.rs` 用户贴图顺序泄漏与空帧重复扁平化、`frame_stats` 样本数恒 3、`ColorPage` 在 `Update` 阶段同步 GPU 回读阻塞、`entity_tree` 隐藏时仍独占世界且 BCn 负缓存穿透）及 `egui_input` 扩展鼠标键折叠（§3.4），拆解 788 行 `tool_window/mod.rs` 与 742 行 `entity_tree.rs`，让全部 16 工具页统一消费 `*_PARAM_RANGES`；在 `remote/` 严格保持 **93 个自定义 BRP 方法 100% 向后兼容**的前提下，修复 3 处非原子部分写与 `perf_stats` 37× 克隆/78× 排序，将 `features/{grading,render_settings}` 567 行接入 `13.7` 新控制面压至 ~85 行、下沉 `ring_census.rs` 354 行并**删除 `remote/common/readback.rs`**、消除 `frame_dump.rs` `.expect()` 并下沉滞留在 `remote/edit/` 的场景机制；本段明确排除 F22（IME/剪贴板/光标）。

**当前状态：✅ 已收官（2026-12-15，`13.10.1`～`13.10.4` 全部完成，320 tests / 0 clippy warnings / 93 BRP 全兼容 / 双场景 release 0 VUID 与读图通过）**

## 前置闸门

- [x] `13.1`～`13.9` 已收官（依赖 `OverlayGpu`、`POST_PARAM_RANGES`/`SKY_PARAM_RANGES`/`SSR_PARAM_RANGES`、全套 `port/`、`instance_records` 解码与 `common::ppm`）。
- [x] 已确认 [总纲 D2 / D5 / D7](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.10.1 | [根治 `overlay/` B1～B6 六大缺陷与输入/节拍问题](13.10.1-根治overlay六大缺陷与输入节拍问题.md) | `overlay/framework/`、`overlay/tool_window/{color,entity_tree,frame_stats}`、`driver/view/grade.rs` | B1～B6 全闭环；`egui_input.rs` 关闭 §3.4 并补控制字符过滤；显式排序 `publish_pointer_capture` + `egui_is_using_pointer()`；删 `PassGate::panel_layers` | ✅（`0f5881688`） |
| 13.10.2 | [拆解 `overlay/` 超大文件、16 页全对齐 `*_PARAM_RANGES` 并收窄门面](13.10.2-拆解overlay超大文件与16页参数真源对齐.md) | `tool_window/`(6 文件)、`entity_tree/`(5 文件)、`color/`(3 文件)、16 个工具页、`overlay/mod.rs` | 超大文件拆分；16 页全对齐唯一真源、`sky.rs` 补 `custom_parser`、`shading.rs` 覆盖 13/13 `RenderMode`、共享 tonemap 控件、清零步号注释与文案、`overlay/mod.rs` 仅 `OverlayPlugin` 为 `pub` | ✅（`b954b87c0`） |
| 13.10.3 | [修复 `remote/` 非原子写与 `perf_stats` 性能炸弹并全面对接 `render` 新控制面](13.10.3-收口remote控制面与消除perf_stats性能炸弹.md) | `remote/features/{grading,render_settings}`、`remote/census/{perf,monitor,ring_census,frame_dump}`、`render/resident/tables/ring_census_port.rs` | 3 处非原子写与 `NaN` TOD 绕过根治、`bloom_set` 补 `tonemap_strength`；`perf_stats` 单快照单 `scratch`；`ring_census_port` 接管解码并**删除 `remote/common/readback.rs`**；`frame_dump` 接 `common::ppm` 零 `.expect()` | ✅（`278284a68`） |
| 13.10.4 | [收敛 `remote/edit/` 与 `scene` 边界、断链清理及双场景全量验收](13.10.4-收敛remote与scene边界及双场景验收.md) | `scene/mechanism/assets/instance_snapshot.rs`、`scene/mechanism/editing/object_ops.rs`、`remote/{edit,features,mod.rs}` | 5 处 `InstanceLedger`+`MeshPool` 循环与 `residency`/`gap` 收口至 `instance_snapshot.rs`；`reload_asset`/`load_world`/`resolve_primitive_source` 下沉 `object_ops.rs`；修 `remote/mod.rs:43` 断链并分组注册 93 方法；双场景 release 0 VUID 与读图验收通过 | ✅（`447158b9e`） |

## 判定线草案摘要

1. **93 个自定义 BRP 方法 100% 向后兼容**：方法名、参数键、错误码与核心 JSON 结构对照 `13.0` 基线全套自动化回归通过。
2. **B1～B6 全闭环**：停留在 `Camera`/`DirectLight` 页时恢复 0.5s 静止节拍（无每帧重建）；`frame_stats` 样本数准确等于 `perf.len()`；`ColorPage` 零 `Update` 同步阻塞回读；`paint.rs` 缩略图频繁切换零贴图释放顺序错位且静止帧零分配；`perf_stats` 单次调用延迟与堆分配显著下降。
3. **架构纯净硬线**：`remote/` 静态 grep 零直接引用底层 GPU/裸字节偏移，`remote/common/readback.rs` 已删除；`overlay/mod.rs` 仅 `OverlayPlugin` 为 `pub`；16 页无任何手写参数边界复制。
4. 零生产 `.expect()`，`待修复清单 §3.4` 全部小账归零，`cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿。

## 边界

- **明确排除 F22**（IME 输入法组合、系统剪贴板、系统光标样式切换，留作独立功能需求）。
- 不改变 16 个工具页的总体功能清单与用户习惯交互布局（只修 Bug、去重复与补齐 3 个遗漏 `RenderMode` 选项）。
- 不更改任何既有 93 个 BRP 方法名或破坏已有外部脚本调用的 JSON 契约。

## 材料

- [施工计划：调试界面与 BRP 远程通道重构](施工计划：调试界面与BRP远程通道重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[待修复清单 §3.4](../../待修复清单/待修复清单.md)
