# 13.7 后处理全链与 UI 渲染底层重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.7` 的任务面板与施工计划。

**一句话说明**：本段全面重构平铺膨胀的 `passes/post/`（11 文件、4,632 行、45 个共享类型 + `driver/prepare/post.rs` 253 行 + `driver/view/grade.rs` + 13 `.wgsl`）与零散的 `passes/overlay/`（4 文件 + `driver/prepare/overlay.rs`）：先修复 `bloom` 跨帧 WAR、`color_scope` 缺 `SHADER_READ` 与工作组清零、`exposure` `measures` 迁 `DeviceStorage` 与读回槽竞争及 2 处生产 `.expect()`，按 D2 独立提交处理 `exposure.wgsl` 亮暗速率反转 / `color_grading` AutoWB 中性旁路 / `tod_grade` 色温量纲三项真 Bug；再将 `post/` 拆解为标准四层并补齐 12.1 遗漏的全套 `port/` 与 `POST_PARAM_RANGES`、`PostGpu::prepare` 收回 253 行并把 `render/mod.rs` 后链出口减半；同时整合 `OverlayPipeline`+`UiVertexRing`+`AtlasGpu` 为单一自治 `OverlayGpu`，彻底剥离 `overlay/framework/paint.rs` 全部 `ash::vk` 代码，并在 WGSL 抽公共 `common/color_space.wgsl`；本段不改后处理数学主体，不增 TAA 或 F22 功能。

**当前状态：✅ 收官（2026-12-15，全 4 项任务 + D2 独立提交已完成并通过双场景 Validation+SyncVal 与读图验收）**

## 前置闸门

- [x] `13.1 公共底座` 已收官（依赖 `core/binding` 描述符池分配助手与 `one_shot_readback` 修复）。
- [x] 已确认 [总纲 D2 / D3 / D7](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.7.1 | 修复 `post/` 同步隐患、显存错放、`.expect()` 与 D2 真 Bug（[记录](13.7.1-后处理同步显存修复与D2真Bug独立提交.md)） | `bloom`、`color_scope`、`exposure`、`post_gpu`、`color_grading`、`tod_grade`、对应 `.wgsl` | `bloom` 补 `COMPUTE_SHADER` 消 WAR、`color_scope` 补 `SHADER_READ` + `Handoff::TransferRead` + `wg_samples` 清零、`exposure` `measures` 迁 `DeviceStorage` + `on_submitted` fence 读回、清 2× `.expect()` 与 2× `dead_code`；D2 独立提交修 `color_grading` AutoWB 中性旁路与 `tod_grade` 绝对开尔文（`exposure.wgsl` 已在 `cb7f251b6c` 修复） | ✅ 完成 |
| 13.7.2 | `passes/post/` 四层拆解、补齐全套 `port/` 与收回 253 行 `prepare`（[记录](13.7.2-后处理四层拆解与强类型控制面收口.md)） | `passes/post/`、`driver/prepare/post.rs`、`driver/view/grade.rs` | 落地 `config`/`resources`/`passes`/`port` 四层（最大单文件 417L `< 450`L），补齐 5 个零 `serde_json` 强类型 port 与 `POST_PARAM_RANGES`，`PostGpu::prepare` 收回 253 行（删 `PostGpuParts`、`grading_params()` 单算），清 11 处死 `Resource`，复用描述符池助手，裁剪 `render/mod.rs` 后链出口 36→15 | ✅ 完成 |
| 13.7.3 | 建统一 `OverlayGpu` 并彻底剥离 `overlay/` 全部 `ash::vk`（[记录](13.7.3-OverlayGpu整合与剥离ash_vk依赖.md)） | `passes/overlay/`、`driver/prepare/overlay.rs`、`vulkan_lifecycle.rs`、`overlay/framework/paint.rs` | 合并 `OverlayPipeline` + `UiVertexRing` + `AtlasGpu` 为唯一 `OverlayGpu`，`overlay/` 静态 grep `ash::vk` 为 0，订正 `overlay_pipeline.rs` 深度格式注释（`VUID-08913`） | ✅ 完成 |
| 13.7.4 | WGSL 抽取 `shaders/common/color_space.wgsl` 与 13 个后处理着色器清洁（[记录](13.7.4-color_space公共着色器与双场景验收.md)） | 13 个后处理/UI `.wgsl` + `build.rs` 核对 | 新增 `common/color_space.wgsl` 统一 5 处 luma 与 3 处 sRGB，删 `smaa_neighborhood.wgsl` 死 `color_sampler`（同步 `SMAA_B_SET_DESC`）与 `color_scope.wgsl` 死 `BINS_U32`，双场景 release Validation+SyncVal 0 VUID / 0 SYNC | ✅ 完成 |

## 判定线草案摘要

1. `passes/post/` 落地四层骨架，全目录单文件 `< 450` 行，全套 `port/` 与 `POST_PARAM_RANGES` 就绪，`render/mod.rs` 后链出口从 36 压至 `≤ 15`。
2. `overlay/framework/` 静态 grep `ash::vk` 为 **0**；`vulkan_lifecycle.rs` 仅挂载单个 `OverlayGpu`。
3. 零生产 `.expect()`、零非测试 `dead_code`、10 处死 `#[derive(Resource)]` 清零；Validation Layer + SyncVal 在开启 ColorScope/Bloom/AutoExposure/SMAA 下 **0 VUID / 0 SYNC-HAZARD**。
4. 若 D2 批准 3 项后处理行为 Bug 修复，均独立成 commit 并附 A/B 实测对照（亮暗切换时间曲线、中性+AutoWB 色温变化、TOD 预设曲线）；保留 `smaa::LDR_FORMAT` 对 `12.3 GI` 与 `12.4 Shadow` 稳定兼容。

## 边界

- 保留 ACES Tonemap、Bloom 降升采样级数、SMAA 三趟算法与 ColorScope 三域统计定义不变，不新增 TAA 或 Motion Vectors（外置条目 21/22）。
- 不在本段改写 `remote/features/{grading,render_settings}.rs` 与 `overlay/pages/{post,color}.rs` 全部实现（仅保编译兼容，由 `13.10` 切换消费本段新 `port/` 与 `POST_PARAM_RANGES`）。
- 3 项 D2 真 Bug 修复严格与纯结构重构分 commit 隔离。

## 材料

- [施工计划：后处理全链与 UI 渲染底层重构](施工计划：后处理全链与UI渲染底层重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[画面功能视觉验证](../../../../rules/画面功能视觉验证.md)
