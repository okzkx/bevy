---
schema: agy-steps/v1
kind: segment
id: "15.7"
step: 15
title: 特性层首批SSAO与SSR迁入独立通道范式
status: completed
status_label: 收官
summary: 选取依赖最清爽的两个屏幕空间特性包 SSAO 与 SSR 作为首批试点，按 FeatureTier::Feature（核心常驻不可卸载）迁入 RenderFeature + RenderPass 独立通道范式并通过 FrameBlackboard 与基础合成交接 ao_set，同步剥离两包在主干七处结构体中的硬连线并验证画质、耗时、显存与验证层零回退
research_docs:
  - title: 新增渲染功能接入指南（双轨手册）
    path: ../../../docs/阅读路线/接入指南.md
  - title: 代码阅读路线总入口
    path: ../../../docs/阅读路线/README.md
---

# 15.7 特性层首批（SSAO 与 SSR）迁入独立通道范式

> 状态：**✅ 已收官**（2026-12-18）｜ 上级：[步骤 15：代码可阅读性和易拓展性](../README.md)

## 计划

本段在 `15.6` 定案并跑通独立渲染通道范式之后，率先把屏幕空间环境光遮蔽（SSAO）与屏幕空间反射（SSR）这两个耦合面最干净的特性核心包迁入 `RenderFeature` + `RenderPass` 范式，用真实渲染管线实证“特性层复用同一套 URP 式范式 + 核心常驻不可关闭卸载 + 黑板交接兜底绑定集”可以做到**零像素偏差、零性能回退、明显减少主干硬连线**。本段不改 SSAO/SSR 算法与画质，也不触碰基础层结构。

- **SSR 率先迁入独立特性通道**：将 `ReflectionGpu` 封装为 `ReflectionFeature`（`FeatureTier::Feature`）与 `ReflectionPass`（挂在 `AfterComposite` 注入点），把每帧 UBO 备料、时域历史奇偶翻转（`on_submitted`）、窗口缩放重建与着色器热重载全收进模块自管，从 `CoreRenderPacks`、`RenderFeatures`、`PreparedFeatures`、`feature_stage`、`submit_stage`、`record_frame` 彻底移除 SSR 专属硬编码字段与分支。
- **SSAO 迁入独立特性通道并打通黑板交接**：将 `SsaoGpu` 封装为 `SsaoFeature`（`FeatureTier::Feature`）与 `SsaoPass`（挂在 `PreLighting` 注入点），每帧在 `prepare` 中将本帧 `ao_set` 写入 `FrameBlackboard`（当用户通过内部设置关闭 SSAO 算法时自动交出 1×1 白图兜底集，保证基础延迟合成的管线布局永不失效），同步清理 SSAO 在主干各处硬连线。
- **双场景零回退实机验收**：在 Sponza 与 Emerald Square 上逐项核对迁移前后的默认成图、SSAO/SSR 开关对比、GPU 分段耗时与总耗时、显存占用、106 个远程接口、`layout_contract`、全量着色器热重载及 Vulkan 验证层 + 同步验证 0 报错。
- **明确不碰什么**：不改 SSAO 或 SSR 的着色算法与默认画质（SSR 进阶优化仍归外置 `#20`）；本段暂不迁 IBL、Shadow、GI 与 Post（留给 `15.8`）；不碰基础层的紧耦合实现。

## 结果

本段已按计划全部收官，屏幕空间反射（SSR）与屏幕空间环境光遮蔽（SSAO）两个特性包全部跑在 `FeatureTier::Feature` 统一独立渲染通道范式上，主干七处硬连线彻底剥离，双场景画质、耗时、显存与验证层均实现零回退：

- **SSR 迁入特性独立通道（`15.7.1`，`2ae7b5460`）**：新增 `ReflectionPass`（`AfterComposite`、`order=100`，精准打点 `TimestampPoint::Ssr`）与 `ReflectionFeature`（`FeatureTier::Feature` 核心常驻），将 UBO 备料、`on_submitted` 历史奇偶翻转、缩放重建与热重载全部收拢进模块自管；`reflection/port/stats.rs` 改为经 `RenderFeatureHost::feature::<ReflectionFeature>()` 只读查靶；彻底清空 `CoreRenderPacks` / `RenderFeatures` / `PreparedFeatures` / `feature_stage` / `submit_stage` / `record_frame` 硬连线并删除 `driver/render_loop/prepare/reflection.rs`。
- **SSAO 迁入特性独立通道并打通黑板交接（`15.7.2`，`0c9467ad7`）**：新增 `SsaoPass`（`PreLighting`、`order=200`，打点 `TimestampPoint::Ssao`）与 `SsaoFeature`（`FeatureTier::Feature`），每帧无论算法开关均稳定向 `FrameBlackboard.feature.ssao_set` 发布合法集（关档交出 1×1 白图兜底集保证延迟合成管线布局恒定）；基础延迟合成改从黑板只读消费 `ssao_set`，`ssao/port/stats.rs` 改为经托管器只读查靶，剥离全部主干硬连线并删除 `driver/render_loop/prepare/ssao.rs`，同时补齐特性关档兜底与不可卸载单测。
- **架构守卫加固与双场景零回退终验（`15.7.3`，`6a1bd8b16`）**：在 `architecture_tests.rs` 新增 `migrated_core_features_have_no_backbone_hardwiring` 守卫（第 9 项），硬锁已迁出特性类型不得回流主干；全仓 **423/423 单测全绿、Clippy 0 告警、106/106 BRP、`layout_contract` 保持 70 管线 / 38 描述符集、70 管线全量着色器实时热重载与双次缩放重建（11 核心包 + 2 托管特性）全过**；
  - **Sponza Release**（103 实例）：GPU p50 `5.020 ms`（`ssao 0.387 ms` / `ssr 0.613 ms`，基线 `5.246 ms`）、CPU p50 `2.216 ms`、VRAM `634.2 MiB`（与基线持平）；
  - **Emerald Square Release**（2,476 实例）：GPU p50 `5.874 ms`（`ssao 0.082 ms` / `ssr 0.237 ms`，基线 `6.025 ms`）、CPU p50 `2.829 ms`、VRAM `2,229.5 MiB`；
  - **Sponza & Emerald Square Debug 验证层 + 同步验证**：默认/关 SSAO/关 SSR LDR 读图无异常，**0 VUID / 0 告警**，优雅退出码 0。

## 任务与记录

| 编号 | 打算做什么 | 结果 | 记录 |
|---|---|---|---|
| 15.7.1 | 将 `reflection`（SSR）迁入 `FeatureTier::Feature` 的独立 `RenderFeature` + `RenderPass`（`AfterComposite`），剥离主干六处硬连线 | ✅ 收官：`ReflectionFeature` / `ReflectionPass` 落地，删除 `prepare/reflection.rs`，420 单测/0 告警与 Sponza 开关/缩窗/热重载/0 VUID 全绿 | 提交 `2ae7b5460` |
| 15.7.2 | 将 `ssao` 迁入 `FeatureTier::Feature` 的独立 `RenderFeature` + `RenderPass`（`PreLighting`），经 `FrameBlackboard` 交接 `ao_set`（含白图兜底）并剥离硬连线 | ✅ 收官：`SsaoFeature` / `SsaoPass` 落地，合成改从黑板消费 `ssao_set`，删除 `prepare/ssao.rs`，422 单测/0 告警与 Sponza 开关/缩窗/热重载/0 VUID 全绿 | 提交 `0c9467ad7` |
| 15.7.3 | 在 Sponza 与 Emerald Square 完成画质、耗时、显存、106 BRP、着色器热重载与验证层 0 报错零回退验收 | ✅ 收官：补齐主干去硬连线架构守卫（423 单测），Sponza 与 Emerald Square Release 及 Debug 验证层双场景画质/耗时/显存/热重载/0 VUID 全过 | 提交 `6a1bd8b16` |

## 详细材料

- **本段施工计划**：[施工计划：特性层首批SSAO与SSR迁入独立通道范式](施工计划：特性层首批SSAO与SSR迁入独立通道范式.md)
- **步骤追加总纲**：[施工计划：扩展与特性独立渲染通道范式三段拆解](../施工计划：扩展与特性独立渲染通道范式三段拆解.md)
- **前置依赖**：[15.6 独立渲染功能与通道范式定案及扩展层标准落地](../15.6-独立渲染功能与通道范式定案及扩展层标准落地/README.md) ｜ [13.6 屏幕空间 AO 与反射管线重构](../../13-全项目分模块重构/13.6-屏幕空间AO与反射管线重构/README.md)
