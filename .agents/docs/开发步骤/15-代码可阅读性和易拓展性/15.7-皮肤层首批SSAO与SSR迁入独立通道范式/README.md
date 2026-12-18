---
schema: agy-steps/v1
kind: segment
id: "15.7"
step: 15
title: 皮肤层首批SSAO与SSR迁入独立通道范式
status: planned
status_label: 待开工
summary: 选取依赖最清爽的两个屏幕空间皮肤包 SSAO 与 SSR 作为首批试点，按 FeatureTier::Skin（核心常驻不可卸载）迁入 RenderFeature + RenderPass 独立通道范式并通过 FrameBlackboard 与骨架合成交接 ao_set，同步剥离两包在主干七处结构体中的硬连线并验证画质、耗时、显存与验证层零回退
research_docs:
  - title: 新增渲染功能接入指南（双轨手册）
    path: ../../../阅读路线/接入指南.md
  - title: 代码阅读路线总入口
    path: ../../../阅读路线/README.md
---

# 15.7 皮肤层首批（SSAO 与 SSR）迁入独立通道范式

> 状态：**⬜ 待开工**（2026-12-18 已立案）｜ 上级：[步骤 15：代码可阅读性和易拓展性](../README.md)

## 计划

本段在 `15.6` 定案并跑通独立渲染通道范式之后，率先把屏幕空间环境光遮蔽（SSAO）与屏幕空间反射（SSR）这两个耦合面最干净的皮肤核心包迁入 `RenderFeature` + `RenderPass` 范式，用真实渲染管线实证“皮肤层复用同一套 URP 式范式 + 核心常驻不可关闭卸载 + 黑板交接兜底绑定集”可以做到**零像素偏差、零性能回退、明显减少主干硬连线**。本段不改 SSAO/SSR 算法与画质，也不触碰骨架层结构。

- **SSR 率先迁入独立皮肤通道**：将 `ReflectionGpu` 封装为 `ReflectionFeature`（`FeatureTier::Skin`）与 `ReflectionPass`（挂在 `AfterComposite` 注入点），把每帧 UBO 备料、时域历史奇偶翻转（`on_submitted`）、窗口缩放重建与着色器热重载全收进模块自管，从 `CoreRenderPacks`、`RenderFeatures`、`PreparedFeatures`、`feature_stage`、`submit_stage`、`record_frame` 彻底移除 SSR 专属硬编码字段与分支。
- **SSAO 迁入独立皮肤通道并打通黑板交接**：将 `SsaoGpu` 封装为 `SsaoFeature`（`FeatureTier::Skin`）与 `SsaoPass`（挂在 `PreLighting` 注入点），每帧在 `prepare` 中将本帧 `ao_set` 写入 `FrameBlackboard`（当用户通过内部设置关闭 SSAO 算法时自动交出 1×1 白图兜底集，保证骨架延迟合成的管线布局永不失效），同步清理 SSAO 在主干各处硬连线。
- **双场景零回退实机验收**：在 Sponza 与 Emerald Square 上逐项核对迁移前后的默认成图、SSAO/SSR 开关对比、GPU 分段耗时与总耗时、显存占用、106 个远程接口、`layout_contract`、全量着色器热重载及 Vulkan 验证层 + 同步验证 0 报错。
- **明确不碰什么**：不改 SSAO 或 SSR 的着色算法与默认画质（SSR 进阶优化仍归外置 `#20`）；本段暂不迁 IBL、Shadow、GI 与 Post（留给 `15.8`）；不碰骨架层的紧耦合实现。

## 结果

尚未开工（2026-12-18 已立案）。

## 任务与记录

| 编号 | 打算做什么 | 结果 | 记录 |
|---|---|---|---|
| 15.7.1 | 将 `reflection`（SSR）迁入 `FeatureTier::Skin` 的独立 `RenderFeature` + `RenderPass`（`AfterComposite`），剥离主干六处硬连线 | 尚未开工 | 待施工 |
| 15.7.2 | 将 `ssao` 迁入 `FeatureTier::Skin` 的独立 `RenderFeature` + `RenderPass`（`PreLighting`），经 `FrameBlackboard` 交接 `ao_set`（含白图兜底）并剥离硬连线 | 尚未开工 | 待施工 |
| 15.7.3 | 在 Sponza 与 Emerald Square 完成画质、耗时、显存、106 BRP、着色器热重载与验证层 0 报错零回退验收 | 尚未开工 | 待施工 |

## 详细材料

- **本段施工计划**：[施工计划：皮肤层首批SSAO与SSR迁入独立通道范式](施工计划：皮肤层首批SSAO与SSR迁入独立通道范式.md)
- **步骤追加总纲**：[施工计划：衣物与皮肤独立渲染通道范式三段拆解](../施工计划：衣物与皮肤独立渲染通道范式三段拆解.md)
- **前置依赖**：[15.6 独立渲染功能与通道范式定案及衣物层标准落地](../15.6-独立渲染功能与通道范式定案及衣物层标准落地/README.md) ｜ [13.6 屏幕空间 AO 与反射管线重构](../../13-全项目分模块重构/13.6-屏幕空间AO与反射管线重构/README.md)
