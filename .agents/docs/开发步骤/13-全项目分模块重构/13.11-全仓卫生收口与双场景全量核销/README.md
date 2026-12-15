# 13.11 全仓卫生收口与双场景全量核销

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.11`（步骤 13 收官段）的任务面板与施工计划。

**一句话说明**：本段作为步骤 13 收官段，首先对已收官的标杆模块 `passes/gi/`（31 `.rs` + 26 `.wgsl`）与 `passes/shadow/`（17 `.rs` + 5 `.wgsl`）执行严格的“零算法/零架构改动、仅静态卫生收口”微调（清零最后 1 处 `unreachable!`、3 处 `dead_code`、2 处 `too_many_arguments`、1 处 `unsafe_op_in_unsafe_fn`、8 处死 `Resource`、6 处硬编码 `FrameUniforms` 偏移与 2 处阴影边界加固）并复核 `ash_macros` 与 `examples/official_reference.rs`，然后对全仓执行逃生口/`#[allow]`/注释/命名/无环架构五项终极扫描，最终在 Sponza 与 Emerald Square 双场景完成 release 性能/VRAM 对比 `13.0` 基线、93 个 BRP 回归、视觉读图验收与 Validation+SyncVal 零 VUID 终审，并同步更新阅读路线与待修复清单；本段不推翻 12.3/12.4 任何渲染算法与四层架构。

**当前状态：⬜ 已立案（2026-12-15，纯文档未开工）**

## 前置闸门

- [ ] `13.0`～`13.10` 全部十一段已收官合入主干。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.11.1 | GI（12.3）与阴影（12.4）标杆模块极少数静态卫生收口（严禁改算法与架构） | `passes/gi/`(31+26 `.wgsl`)、`passes/shadow/`(17+5 `.wgsl`)、`ash_macros`、`examples/official_reference.rs` | 清 `gi/passes/scheduler.rs:376` `unreachable!()`、移 `gi/config/volume.rs:277,285,294` 3× `dead_code` 入测试、修 `volume_tests.rs:219`、消 `gi/passes/{debug_view:152,screen_chain:257}` 2× `too_many_arguments`、清 `shadow/passes/depth_pass.rs` `unsafe_op_in_unsafe_fn`、清 8 处死 `Resource`（5 GI + 3 Shadow）、删 `ScreenOnly` 死字段与 8 个未使用 GI WGSL 函数、对齐 `patch_view.wgsl:165` view 9 与 `estimation`、订正 `144B→160B` 与旧路径注释、统一 `targets.rs` 用 `one_shot_image`、`estimate_probe.rs` 6 处裸偏移改调 `13.2` `unpack_frame_uniforms`、阴影 `mask_commands` 绘制数 clamp 至 `MASK_COMMAND_CAPACITY` 且为 `counts_readback` 补 `TRANSFER_WRITE→HOST_READ` 屏障；核验 `ash_macros` 与 `official_reference.rs` | 待施工 |
| 13.11.2 | 全仓五项静态卫生终审（逃生口/`#[allow]`/注释/命名/无环依赖） | `ash_renderer/` 全部 `.rs` & `.wgsl`、`Cargo.toml` | 生产逃生口归 0；非白名单 `#[allow]` 归 0（白名单仅留 `lib.rs:49` 等逐条留账项）；全仓 `.rs` & `.wgsl` 零步骤号/日期/演进史与失真注释；新增文件名 100% 合 `§2.2`；六层无环 + `render/core` 零回指 + `scene/mechanism` 无环 + `overlay/framework` 零 `ash::vk` + `remote/` 零穿透全部静态自动化脚本核验通过 | 待施工 |
| 13.11.3 | 双场景全量性能/VRAM/93 BRP/截图/验证层终验（对照 `13.0` 基线） | Sponza + Emerald Square（1600×900 release + Validation/SyncVal） | 产出 `13.11` 对比 `13.0` 实测对照表：整帧与各分段 GPU/CPU p50/p95 与 VRAM 持平或优于基线（显性兑现 RT 调试图懒分配、透明 0 行跳过、Hi-Z 半分辨率、单次 `wait_idle` resize、静止 UI 节拍、`perf_stats` 单次快照等收益）；93 BRP 全回归通过；默认+特殊视角+D2 A/B 读图验收全过；Validation + SyncVal 全场景 **0 VUID / 0 SYNC-HAZARD** | 待施工 |
| 13.11.4 | 同步项目文档、阅读路线与待修复清单台账 | `.agents/docs/阅读路线/`、`待修复清单.md`、`学习目标实现步骤.md`、`学习目标执行记录归档.md` | 更新阅读路线匹配最新四层目录与新 `IblGpu`/`OverlayGpu`；在 `待修复清单.md` 核销 F32 与 §3.4 全部已关闭项；汇总步骤 13 全段验收结论并归档 | 待施工 |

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
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[画面功能视觉验证](../../../../rules/画面功能视觉验证.md)、[测试规范与方式](../../../../rules/测试规范与方式.md)
