# 11.6 文件命名审查（任务面板）

> 2026-12-04 立案并施工，✅ 收官（分支 `goal/11.6`；两轮共 **37 项改名**，判定线 1～6 全过、7 结构性核销）。施工依据：[施工计划：文件命名审查](施工计划：文件命名审查.md)（2026-12-04 立案）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把 `ash_renderer` 全部 285 个 `.rs` 文件名按"打开前能否说清职责"过一遍，改名两类——名不符实的（如 `core/device/ray_tracing.rs` 实为能力门，应叫 `ray_tracing_support.rs`）与简写丢可读性的（如 `buffer/allocation/contract.rs`/`handle.rs`/`role.rs` 实为 `MemoryContract`/`BufferHandle`/`BufferRole`，应叫 `memory_contract.rs`/`buffer_handle.rs`/`buffer_role.rs`），一轮以证据抽取 + 启发式初筛，二轮派 9 个只读 SubAgent 按顶层模块分片逐文件通读全文复核，主 Agent 统一口径并合并；只改文件名、`mod`/`use` 与源扫描 `include_str!` 路径，不拆文件、不搬位置、不合并类型、不改内容语义与渲染结果。

**状态：✅ 收官（2026-12-04）**——37 项改名（一轮启发式 26 + 二轮 9 个只读 SubAgent 逐文件通读 11）已落地并提交至临时分支 `goal/11.6`；判定线与记录见下表。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.6.1 | 口径定稿（D1～D4）、全量/重名/源扫描三张清单、基线记录、9 片分片表 | [11.6.1-口径与清单](11.6.1-口径与清单.md) |
| 11.6.2 | 分片审查（逐片审查、二轮 9 个只读 SubAgent 逐文件通读复核、主 Agent 仲裁），产「保留/改名」清单 | [11.6.2-分片审查记录](11.6.2-分片审查记录.md)（37 项改名 + 保留理由 + 7 项否决） |
| 11.6.3 | 改名执行（分批 `git mv` + 同步 `mod`/`use`/`include_str!`，每批 `cargo check`；B11 含 `draw.rs` 的 include 同步） | [11.6.3-改名执行记录](11.6.3-改名执行记录.md) |
| 11.6.4 | 同名跨层消歧与代码内文件名指针订正 | [11.6.4-同名消歧与指针订正](11.6.4-同名消歧与指针订正.md)（27→20） |
| 11.6.5 | 判定线核销、三处状态同步与收尾 | [11.6.5-判定线核销](11.6.5-判定线核销.md) |

## 前置闸门

- **建议等 11.4、11.5 收官后再动 `render` 片**（见计划 §6-D5）：11.4 搬文件、11.5 新增 `light_record.rs`，先改名会导致它们施工时路径再改一遍。与 11.4/11.5 不重叠的片（`common`/`scene`/`overlay`/`remote`）可先做。
- 施工前先记录基线：`cargo test -p ash_renderer --lib` 通过数与测试名清单、`cargo clippy -p ash_renderer --all-targets` 告警数、`git ls-files ash_renderer/src` 文件清单。
- 计划 §6 **D1～D4 未拍板**，11.6.1 需先把分片维度、"名不符实"判据、同名消歧策略、执行归属定死。

## 判定线

草案见[施工计划 §4](施工计划：文件命名审查.md#4-判定线草案)，共 7 条；核心是"**只动文件名与路径**（`git diff -M` 内容改动只在 `mod`/`use`/`include` 行）+ **测试与类型清单守恒** + **旧模块名零残留** + **简写项已还原**（`contract.rs`/`handle.rs`/`role.rs` 一类碎片名不得残留）"。

## 分片与已核实样例

分片（9 片，按顶层模块，见计划 §6-D1）：

| 片 | 覆盖目录 | 约文件数 |
|---|---|---|
| S1 | `common/` + `lib.rs` + `main.rs` | 6 |
| S2 | `scene/` | 31 |
| S3 | `overlay/` | 24 |
| S4 | `remote/` | 31 |
| S5 | `driver/` | 40 |
| S6 | `render/core/` | 60 |
| S7 | `render/resident/` | 14 |
| S8 | `render/passes/` | 55 |
| S9 | `render/frame/` + `render/stats/` + `render/registry` + `render` 根 | 13 |

已核实样例（详见计划 §1.3）：名不符实——`core/device/ray_tracing.rs`→`ray_tracing_support.rs`、`common/syntax.rs`→`error_syntax.rs`/`tier_sugar.rs`、`render/frame/record.rs`→`record_frame.rs`；简写丢可读性——`core/device/buffer/allocation/contract.rs`→`memory_contract.rs`（`MemoryContract`）、`handle.rs`→`buffer_handle.rs`（`BufferHandle`）、`role.rs`→`buffer_role.rs`（`BufferRole`）；五处 `ray_tracing` 同名跨层待消歧。

## 材料清单

- 计划：[施工计划：文件命名审查](施工计划：文件命名审查.md)（2026-12-04 立案）。
- 规则正本：《[代码生成规范](../../../../rules/代码生成规范.md)》§2.2——文件名应当是文件里的主角名词、不得把主角名砍成失去上下文的简写（只保留领域通行缩写）。
- 相关背景：[11.2 注释版本号清理](../11.2-注释版本号清理/README.md)（SubAgent 分片 + 主 Agent 统一口径的先例）、[11.3 共享类型拆文件](../11.3-共享类型拆文件/README.md)（文件归属先例；本段只改名不拆）、[11.4 resident 与 layout 结构优化](../11.4-resident与layout结构优化/README.md)（搬位置；本段不动位置）、[11.5 Light 代码优化](../11.5-Light代码优化/README.md)（新增 `light_record.rs`，本段改名需避开其施工窗口）。
