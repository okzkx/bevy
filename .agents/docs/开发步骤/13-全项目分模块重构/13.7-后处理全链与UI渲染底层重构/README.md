# 13.7 后处理全链与 UI 渲染底层重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.7` 的任务面板与施工计划。

**一句话说明**：本段全面重构平铺膨胀的 `passes/post/`（11 文件、4,632 行、45 个共享类型 + `driver/prepare/post.rs` 253 行 + `driver/view/grade.rs` + 13 `.wgsl`）与零散的 `passes/overlay/`（4 文件 + `driver/prepare/overlay.rs`）：先修复 `bloom` 跨帧 WAR、`color_scope` 缺 `SHADER_READ` 与工作组清零、`exposure` `measures` 迁 `DeviceStorage` 与读回槽竞争及 2 处生产 `.expect()`，按 D2 独立提交处理 `exposure.wgsl` 亮暗速率反转 / `color_grading` AutoWB 中性旁路 / `tod_grade` 色温量纲三项真 Bug；再将 `post/` 拆解为标准四层并补齐 12.1 遗漏的全套 `port/` 与 `POST_PARAM_RANGES`、`PostGpu::prepare` 收回 253 行并把 `render/mod.rs` 后链出口减半；同时整合 `OverlayPipeline`+`UiVertexRing`+`AtlasGpu` 为单一自治 `OverlayGpu`，彻底剥离 `overlay/framework/paint.rs` 全部 `ash::vk` 代码，并在 WGSL 抽公共 `common/color_space.wgsl`；本段不改后处理数学主体，不增 TAA 或 F22 功能。

**当前状态：⬜ 已立案（2026-12-15，纯文档未开工）**

## 前置闸门

- [ ] `13.1 公共底座` 已收官（依赖 `core/binding` 描述符池分配助手与 `one_shot_readback` 修复）。
- [ ] 已确认 [总纲 D2 / D3 / D7](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.7.1 | 修复 `post/` 同步隐患、显存错放、`.expect()` 与 3 项 D2 真 Bug | `bloom.rs`、`color_scope.rs`、`exposure.rs`、`post_gpu.rs`、`color_grading.rs`、`tod_grade.rs`、对应 `.wgsl` | `bloom.rs:606` 补 `COMPUTE_SHADER` 消 WAR、`color_scope.rs:677` 补 `SHADER_READ` 且删冗余屏障、`color_scope.wgsl:146` 显式清零 `wg_samples`+barrier、`exposure.rs:274` `measures` 迁 `DeviceStorage`、`post_gpu.rs:171` 修读回竞争、清 2× `.expect()` 与 2× 错放 `#[allow(dead_code)]`；依 D2 独立提交修 `exposure.wgsl:96-97`、`color_grading.rs:158`、`tod_grade.rs` 色温量纲 | 待施工 |
| 13.7.2 | `passes/post/`（4,632 行）四层拆解、补齐全套 `port/` 与收回 253 行 `prepare` | `passes/post/`(11)、`driver/prepare/post.rs`(253L)、`driver/view/grade.rs` | 落地 `config`/`resources`/`passes`/`port` 四层（单文件 `<450`L），补齐 `bloom`/`exposure`/`smaa`/`color_scope`/`color_grading` 强类型 port 与 `POST_PARAM_RANGES`，`PostGpu::prepare` 收回 253 行（删 `PostGpuParts`、消除 `SmaaInfo` 在 driver 手打 32B 与 `grading_params()` 双算），清 10 处死 `Resource`，复用 `13.1` 描述符池助手，统一 `LDR_FORMAT`，裁剪 `render/mod.rs` 后链出口 36→≤15 | 待施工 |
| 13.7.3 | 建统一 `OverlayGpu` 并彻底剥离 `overlay/framework/paint.rs` 全部 `ash::vk` | `passes/overlay/`(4)、`driver/prepare/overlay.rs`、`vulkan_lifecycle.rs`、`overlay/framework/paint.rs` | 将 `OverlayPipeline` + `UiVertexRing` + `AtlasGpu` + `upload_rgba8` 合并为单一自治 `OverlayGpu`（消除 `vulkan_lifecycle` 3 个散落资源与 `paint.rs` 2×55L 上传重复，达成 `overlay/framework` 零 `ash::vk`），订正 `overlay_pipeline.rs:262` 失真 `VUID-08914` 注释 | 待施工 |
| 13.7.4 | WGSL 抽取 `shaders/common/color_space.wgsl` 与 13 个后处理着色器清洁 | 13 个后处理/UI `.wgsl` + `build.rs` 核对 | 新增 `common/color_space.wgsl` 统一 5 处 Rec.709 luma 与 3 处 sRGB 转换，删 `smaa_neighborhood.wgsl:18` 死 `@binding(2) color_sampler` 与 `color_scope.wgsl:45` 死 `BINS_U32`，核对 4 个后处理 UBO 在 `HOST_LAYOUT_GATE` 注册，清 15 处步骤号/失真注释 | 待施工 |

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
