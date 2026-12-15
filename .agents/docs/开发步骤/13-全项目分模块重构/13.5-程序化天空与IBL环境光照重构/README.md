# 13.5 程序化天空与 IBL 环境光照重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.5` 的任务面板与施工计划。

**一句话说明**：本段彻底解剖全仓最大单体巨石 `passes/ibl/environment.rs`（1,452 行）并同步重构轻量模块 `passes/sky/`（2 文件）及 10 个天空/IBL `.wgsl`：为 IBL 建立标准四层骨架与 `IblStage`/`IblGpu`，利用字段声明即 Drop 序在编译期彻底根除 `L1219 panic!`、`Option<ComputePipeline>` 与手写 `Drop`，闭合 `new()` 半建句柄泄漏，把状态发布移至 `on_submitted()`，合并 6 次 cubemap 回读为单次 6 层回读并补齐首帧前 `initialized` 布局守卫，将 `ibl_env` 移出 `SceneInput`；同时为 `sky` 补齐 `SKY_PARAM_RANGES` 唯一真源、原子设置与修正 `sky`/`ibl` 因果颠倒的 `trace_outcome`，清理 `sky.wgsl` 死分支与 10 个着色器过时注释；本段不改变大气散射模型、SH-L2、GlobalProbe 16 桶与 GGX IBL 烘焙算法。

**当前状态：✅ 收官（2026-12-15；270/270 单测 + `clippy -D warnings` + Sponza/Emerald 双场景 release 验收全绿，0 VUID / 0 SYNC）**

## 前置闸门

- [x] `13.1 公共底座` 已收官（依赖 `half_to_f32` 下沉至 `common::bytes`、`octahedral` 下沉至 `core/math/`、`one_shot_readback` 修复）。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.5.1 | 解剖 1,452 行 `ibl/environment.rs` 为四层骨架 + `IblStage`/`IblGpu` | `passes/ibl/` + `vulkan_lifecycle.rs` + `prepare/ibl.rs` | 拆分为 `config/{settings,bake_plan}`、`resources/{layouts,targets,readback}`、`passes/{pipelines,bake_draw}`、`port/{commands,stats,census}` + `ibl_gpu.rs`，单文件 `<450` 行；非 `Option` `pipelines` 声明在 `targets` 之前，编译期消灭 `L1219 panic!` 与手写 `Drop`；闭合 `L514-761` 半建泄漏；`ibl_env` 移出 `SceneInput` 并对齐 `init_chain!` | ✅（`1ad10293d`） |
| 13.5.2 | 修复 IBL 状态发布、回读、同步与端口缺陷 | `passes/ibl/`(`ibl_gpu`, `readback`, `port`) + `remote/features/ibl.rs` | `initialized`/`dfg_baked`/`captured_hash` 迁至 `on_submitted()`；`sky_hash` 改为穷尽解构 `let SkySettings { .. } = *input.sky`；删除 `L913` 冗余屏障；6 次 `readback_cube` 合为单次 6-layer 回读、`readback_dfg` 复用 `readback_image_region`；`ibl_census` 首帧前守卫 `initialized` 防 `UNDEFINED` VUID；原子 `apply_ibl_settings`、修 `:341` NaN 均值分母、`:299` 硬编码 `128`、`:222` `64→256 float`；删 `octahedral.rs` 与 `half_to_f32` 重导出 | ✅（`fb5ece02d`） |
| 13.5.3 | 重构轻量模块 `passes/sky/` 并修正 `sky`/`ibl` `trace_outcome` | `passes/sky/` + `passes/ibl/config/settings.rs` + `remote/features/sky.rs` | 拆出 `config/settings.rs`（含共享 `SKY_PARAM_RANGES`）与强类型 `port.rs`（原子 apply、去重 `validate_rgb`、`sky_stats` 回显 `uniform_*`），修复 `sky`/`ibl` 因果颠倒的 `trace_outcome` | ✅（`b547a9d63`） |
| 13.5.4 | 清理 10 个 Sky/IBL `.wgsl` 死代码与过时注释 | 10 个天空/IBL `.wgsl` | 删除 `sky.wgsl` 死分支（`above_horizon == false`）、修 `brdf_lut.wgsl` `textureDimensions`、清零全部 10 个 WGSL 失真与步骤号注释 | ✅（`9cce69eef`） |

## 判定线草案摘要

1. `passes/ibl/` 零 `panic!`、零 `Option<ComputePipeline>`、零手写 `Drop` 析构编排、单文件均 `< 450` 行。
2. 首帧渲染完成前调用 `ibl_census` 安全返回未初始化/空状态且零 `UNDEFINED` 布局 VUID；6-layer 单次 cubemap 回读与原 6 次结果逐像素等价。
3. `sky_set`/`ibl_set` 传入非法参数时保持原子拒绝不产生部分写入；`sky_stats` 完整回显 `uniform_*`；`trace_outcome` 与实际烘焙状态一致。
4. 保持 `IBL_SET_DESC` 对 `lighting`/`transparent`/`gi` 零破坏；IBL 自检、天空昼夜切换与画面验收全绿；验证层 + SyncVal 零 VUID。

## 边界

- 保留 `IBL_SET_DESC` 槽号与绑定布局不变，确保零惊动 `12.3 GI`、`lighting` 与 `transparent`。
- 不改变程序化天空大气散射公式、SH-L2 阶数、GlobalProbe 16 桶布局与 GGX 粗糙度 mip 级数。
- 不在本段修改 `overlay/pages/sky.rs`（留 `13.10` 切换消费本段导出的 `SKY_PARAM_RANGES`）。

## 材料

- [施工计划：程序化天空与 IBL 环境光照重构](施工计划：程序化天空与IBL环境光照重构.md)
- 施工记录：[13.5.1 解剖 IBL 巨石与 IblStage 自治包](13.5.1-解剖IBL巨石与IblStage自治包.md) ｜ [13.5.2 IBL 控制面强类型化与缺陷闭环](13.5.2-IBL控制面强类型化与缺陷闭环.md) ｜ [13.5.3 Sky 模块重构与 trace_outcome 修正](13.5.3-Sky模块重构与trace_outcome修正.md) ｜ [13.5.4 着色器清理与双场景验收](13.5.4-着色器清理与双场景验收.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[System 错误处理规范](../../../../rules/System错误处理规范.md)
