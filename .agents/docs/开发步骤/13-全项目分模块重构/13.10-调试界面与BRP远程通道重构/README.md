# 13.10 调试界面与 BRP 远程通道重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.10` 的任务面板与施工计划。

**一句话说明**：本段同步重构两大顶层交互出口——egui 调试界面 `overlay/`（27 文件）与 BRP 远程通道 `remote/`（35 文件）：在 `overlay/` 逐一根治全量审计抓出的 **B1～B6** 六大真实缺陷（TOD 滑杆量纲/范围错、停在 `Camera`/`DirectLight` 页触发 `light_gizmo_changed()` 每帧死循环重跑、`paint.rs` 用户贴图顺序泄漏与空帧重复扁平化、`frame_stats` 样本数恒 3、`ColorPage` 在 `Update` 阶段同步 GPU 回读阻塞、`entity_tree` 隐藏时仍独占世界且 BCn 负缓存穿透）及 `egui_input` 扩展鼠标键折叠（§3.4），拆解 788 行 `tool_window/mod.rs` 与 742 行 `entity_tree.rs`，让全部 16 工具页统一消费 `*_PARAM_RANGES`；在 `remote/` 严格保持 **93 个自定义 BRP 方法 100% 向后兼容**的前提下，修复 3 处非原子部分写与 `perf_stats` 37× 克隆/78× 排序，将 `features/{grading,render_settings}` 567 行接入 `13.7` 新控制面压至 ~85 行、下沉 `ring_census.rs` 354 行并**删除 `remote/common/readback.rs`**、消除 `frame_dump.rs` `.expect()` 并下沉滞留在 `remote/edit/` 的场景机制；本段明确排除 F22（IME/剪贴板/光标）。

**当前状态：⬜ 已立案（2026-12-15，纯文档未开工）**

## 前置闸门

- [ ] `13.1`～`13.9` 已收官（依赖 `OverlayGpu`、`POST_PARAM_RANGES`/`SKY_PARAM_RANGES`/`SSR_PARAM_RANGES`、全套 `port/`、`instance_records` 解码与 `common::ppm`）。
- [ ] 已确认 [总纲 D2 / D5 / D7](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.10.1 | 根治 `overlay/` B1～B6 六大缺陷与输入/节拍问题 | `overlay/framework/`、`overlay/pages/{color,entity_tree,frame_stats}`、`overlay/tool_window/` | 修 B1（TOD 绝对 K 滑杆 + `-90..=90` + 单调保护 + `mood_gate` `low<=high`）、B2（删 `light_gizmo_changed()` 终结 `Camera`/`DirectLight` 页每帧死循环）、B3（`paint.rs` 去重 `user_sets`、绘制后执行 `user_frees`、缓存 `UiStream` + `slot_gen` 静止零分配）、B4（`frame_stats` 样本数改为 `perf.len()` 而非恒 `3`）、B5（剥离 `ColorPage` `Update` 同步 GPU `OneShotReadback`，改由 `driver` `Last` 驱动并接通单帧抓拍显示）、B6（隐藏/非激活门控独占 `collect_selected_details` 且修 `cache.0.get(&id).cloned().flatten()` BCn 负缓存穿透）；修 `egui_input.rs` `Back=Extra1/Forward=Extra2/Other=None`（闭 §3.4）与控制字符过滤；排序 `publish_pointer_capture` 与 `run_egui_pass` + 补 `ctx.is_using_pointer()`；删死 `PassGate::panel_layers` | 待施工 |
| 13.10.2 | 拆解 `overlay/` 超大文件、16 页全对齐 `*_PARAM_RANGES` 并收窄门面 | `tool_window/mod.rs`(788L)、`entity_tree.rs`(742L)、`color/`、`widgets/`、16 个工具页、`overlay/mod.rs` | `tool_window/mod.rs` 拆 6 子文件，`entity_tree.rs` 拆 5 子文件，`color/` 拆 3 子文件，`widgets/` 拆 2 子文件；16 页全改引用 `*_PARAM_RANGES` 唯一真源、修 `sky.rs` 缺 `custom_parser`、补全 `shading.rs` 缺失的 3 个 `RenderMode`、统一 `PostPage`/`ColorPage` tonemap 与 `PipelinePage` Gi→Ibl 开关、清 20 处过时/步号注释与 UI 步号文案（`10.1`/`10.2`）、收窄 `overlay/mod.rs` 仅 `OverlayPlugin` 为 `pub` | 待施工 |
| 13.10.3 | 修复 `remote/` 非原子写与 `perf_stats` 性能炸弹并全面对接 `render` 新控制面 | `remote/features/{grading,render_settings,perf,monitor,cull,lod,shadow,transparent,gi_dump}`、`remote/census/ring_census.rs`、`remote/common/readback.rs` | 修 3 处非原子部分写（`color_grading_set`/`bloom_set`/`exposure_set`）+ `is_finite()`/`NaN` TOD 绕过 + `bloom_set.current.tonemap_strength`；消 `perf_stats` **37× 全快照克隆（~12.7 MB）+ 78× 排序**与 `monitor_stats:39` 全克隆（改用 `PerfLedger::percentiles` + `latest()` + `pub const CAPACITY`）；`features/{grading,render_settings}` 接 `13.7` 控制面（567L → ~85L）；`ring_census.rs`（354L → ~75L）下沉至 `render/resident/tables/ring_census_port.rs` 并**彻底删除 `remote/common/readback.rs`**；下沉 `cull`/`lod`/`shadow`/`transparent`/`gi_dump` 残余至对应 `render` port | 待施工 |
| 13.10.4 | 收敛 `remote/edit/` 与 `scene` 边界、清 `frame_dump` `.expect()` 与断链清理 | `remote/edit/*`、`remote/scene/*`、`remote/capture/frame_dump.rs`、`remote/mod.rs` | 5 处重复 `InstanceLedger`+`MeshPool` 遍历迁至 `scene/mechanism/assets/instance_snapshot.rs`；下沉 `residency`/`gap` 至 `scene` port；`frame_dump.rs` 改用 `common::ppm` 消 `.expect()`；下沉 `edit/{scene,mouse,assets,objects,generate,shapes}` 滞留机制并统一 `AssetPath::try_parse`；修 `remote/mod.rs:43` 死链、清 6 处过时注释并分组注册 93 方法 | 待施工 |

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
