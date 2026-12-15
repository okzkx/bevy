# 13.11 全仓卫生收口与双场景全量核销

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.11`（步骤 13 收官段）的任务面板与施工计划。

**一句话说明**：本段作为步骤 13 收官段，首先对已收官的标杆模块 `passes/gi/`（31 `.rs` + 26 `.wgsl`）与 `passes/shadow/`（17 `.rs` + 5 `.wgsl`）执行严格的“零算法/零架构改动、仅静态卫生收口”微调（清零最后 1 处 `unreachable!`、3 处 `dead_code`、2 处 `too_many_arguments`、1 处 `unsafe_op_in_unsafe_fn`、8 处死 `Resource`、6 处硬编码 `FrameUniforms` 偏移与 2 处阴影边界加固）并复核 `ash_macros` 与 `examples/official_reference.rs`，然后对全仓执行逃生口/`#[allow]`/注释/命名/无环架构五项终极扫描，最终在 Sponza 与 Emerald Square 双场景完成 release 性能/VRAM 对比 `13.0` 基线、93 个 BRP 回归、视觉读图验收与 Validation+SyncVal 零 VUID 终审，并同步更新阅读路线与待修复清单；本段不推翻 12.3/12.4 任何渲染算法与四层架构。

**当前状态：✅ 已收官（2026-12-15，分支 `goal/13.11`，`13.11.1`～`13.11.4` 全部实测通过，步骤 13 总纲十条总判定线 10/10 全绿）**

## 前置闸门

- [x] `13.0`～`13.10` 全部十一段已收官合入主干。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线实证） | 状态 |
|---|---|---|---|---|
| 13.11.1 | GI（12.3）与阴影（12.4）标杆模块极少数静态卫生收口（严禁改算法与架构） | `passes/gi/`、`passes/shadow/`、`ash_macros`、`examples/official_reference.rs` | 清零最后 1 处 `unreachable!()`、3× `dead_code`、1× `disallowed_methods`、3× `too_many_arguments`、1× `unsafe_op_in_unsafe_fn`、8× 死 `Resource`、`ScreenOnly` 死字段、7 个零调用 WGSL 辅助函数与 5 处过时注释；`targets.rs` 统切 `one_shot_image`；对齐 `patch_view.wgsl` view 9；阴影补齐 `mask_commands` clamp 与 `counts_readback` `TRANSFER_WRITE→HOST_READ` 屏障；`ash_macros` 与 `official_reference.rs` 0 warnings（提交 `8130723ab`，见[13.11.1 记录](13.11.1-GI与阴影标杆静态卫生与护栏收口.md)） | ✅ 收官 |
| 13.11.2 | 全仓五项静态卫生终审（逃生口/`#[allow]`/注释/命名/无环依赖） | `ash_renderer/` 全部 481 `.rs` + 88 `.wgsl`、`Cargo.toml` | 清零最后 4 处 `too_many_arguments` 与 44 处步骤号注释；自动化终审 569 文件：生产逃生口 **0**、非白名单 `#[allow]` **0**（唯一留账 `lib.rs:49`）、步号/叙事注释 **0**、悬空 `include_str!` **0**、六层无环与跨层零泄漏全过；`≥500` 行大文件 `30→14`（零千行文件）；319 tests / 0 clippy warnings / `crates/*` 0 改动 / 0 新增依赖（提交 `b9d4bcd38`，见[13.11.2 报告](13.11.2-全仓五项静态卫生终审报告.md)） | ✅ 收官 |
| 13.11.3 | 双场景全量性能/VRAM/93 BRP/截图/验证层终验（对照 `13.0` 基线） | Sponza + Emerald Square（1600×900 release + Validation/SyncVal） | 按 `13.0` 同口径（稳态 120 帧）对照：Sponza VRAM `651.70→621.98 MiB`（`−29.72 MiB`）、GPU p50 `4.769→4.156 ms`（`−12.9%`）、Compute `0.362→0.075 ms`（`−79.3%`）；Emerald VRAM `2267.60→2233.23 MiB`（`−34.37 MiB`）、GPU mean `5.417→5.218 ms`（`−3.7%`）；93/93 BRP 精确匹配、SSR scale 往返 `0.00 MiB` 增量、4 次 resize 精确 4 条 `device_wait_idle=1`；4 张真机截图读图验收通过（diff `0.20%～0.83%`）；全程 **0 VUID / 0 SYNC-HAZARD / 0 ERROR / exit 0**（见[13.11.3 报告](13.11.3-双场景全量性能与93BRP终验报告.md)） | ✅ 收官 |
| 13.11.4 | 同步项目文档、阅读路线与待修复清单台账 | `.agents/docs/阅读路线/`、`待修复清单.md`、`学习目标实现步骤.md`、`学习目标执行记录归档.md` | 更新阅读路线全部 8 篇核心文档（91 处源码/shader 路径 0 缺失）；核实 `待修复清单.md` 中 F32 与 §3.4 全闭环（F22/F28 清晰留开）；同步步骤 13 README、路线图与归档完成全步收官（见[13.11.4 记录](13.11.4-阅读路线与台账同步收官.md)） | ✅ 收官 |

## 判定线草案摘要

1. 步骤 13 总纲 [第 5 节 10 条总判定线](../施工计划：全项目分模块重构总纲.md#5-步骤级总判定线草案10-条) **10/10 逐条实测全绿**。
2. `passes/gi` 与 `passes/shadow` 视觉与数值回归相对 `13.0` 基线零偏移（纯卫生收口）。
3. `cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿，Sponza + Emerald Square 双场景 release 实测数据与 Validation + SyncVal 零告警实证入档。
4. 阅读路线与待修复清单同步无断链、无过时路径。

## 边界

- 对 `passes/gi/` 与 `passes/shadow/` **严禁**修改任何 GI 采样/探针/表面缓存算法、阴影级联/PCF/PCSS 算法或四层目录架构，仅做上述明确列出的静态卫生与两处安全护栏。
- 不在本段夹带任何外置拓展功能（VSM、VT、TAA、F22、F28 等）。
- 不修改 Bevy 上游 crate，不引入新依赖。

## 材料

- [施工计划：全仓卫生收口与双场景全量核销](施工计划：全仓卫生收口与双场景全量核销.md)
- [13.11.1 GI 与阴影标杆静态卫生与护栏收口](13.11.1-GI与阴影标杆静态卫生与护栏收口.md)
- [13.11.2 全仓五项静态卫生终审报告](13.11.2-全仓五项静态卫生终审报告.md)
- [13.11.3 双场景全量性能与 93 BRP 终验报告](13.11.3-双场景全量性能与93BRP终验报告.md)
- [13.11.4 阅读路线与台账同步收官](13.11.4-阅读路线与台账同步收官.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[画面功能视觉验证](../../../../rules/画面功能视觉验证.md)、[测试规范与方式](../../../../rules/测试规范与方式.md)
