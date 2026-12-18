---
schema: agy-steps/v1
kind: segment
id: "15.8"
step: 15
title: 皮肤层核心光影迁入范式与三层总收官
status: planned
status_label: 待开工
summary: 将剩余核心光影皮肤包 IBL、Shadow（三通道）与 GI（SCGI v2 多通道）全部迁入 FeatureTier::Skin 独立通道范式，敲定 Post 在皮肤润色与骨架呈现出口之间的清晰分工，升级架构守卫锁死三层边界并刷新全套阅读路线与接入指南，在三大正式场景完成全量零回退总收官
research_docs:
  - title: 新增渲染功能接入指南（双轨手册）
    path: ../../../阅读路线/接入指南.md
  - title: SCGI 全景与数据流
    path: ../../../笔记/SCGI/01-全景与数据流.md
  - title: Shadow v2 方向光级联阴影与接触阴影
    path: ../../../笔记/光照与材质/Shadow_v2方向光级联阴影与接触阴影.md
---

# 15.8 皮肤层核心光影（IBL、Shadow、GI）迁入范式与三层总收官

> 状态：**⬜ 待开工**（2026-12-18 已立案）｜ 上级：[步骤 15：代码可阅读性和易拓展性](../README.md)

## 计划

本段在 `15.7` 验证跑通皮肤层通道范式、之后，为后续[步骤 16：SCGI 与阴影渲染缺陷专项优化](../../16-SCGI与阴影渲染缺陷专项优化/README.md)（`16.1`～`16.3`）在独立皮肤模块内精修画质铺平轨道，把剩余最核心的三块光影皮肤——天空环境光照（IBL）、方向光级联阴影（Shadow，一功能跨三阶段）与表面缓存全局光照（GI，一功能跨两阶段）——全部收归统一的 `RenderFeature` + `RenderPass` 范式，同时把后处理 `Post` 的“皮肤润色 vs 骨架呈现出口”边界钉死，最后补齐三层架构守卫、全面刷新《阅读路线》和新版《接入指南》，并在三大正式场景完成总收官验收。

- **IBL 与多通道 Shadow 迁入皮肤范式**：`IblFeature` 在 `PreCompute` 烘焙天空环境贴图并向 `FrameBlackboard` 发布 `ibl_set`；`ShadowFeature` 作为典型多通道皮肤，在单模块内按需向 `PreCompute`（阴影命令组装）、`ShadowDepth`（级联深度光栅化）与 `PreLighting`（屏幕阴影遮罩）三个注入点投递 Pass，并通过黑板交出 `shadow_set` 与 `shadow_mask_set`，同步移除主干硬连线。
- **多通道 GI 迁入皮肤范式并敲定 Post 边界**：`GiFeature` 消费骨架光追底座产出的只读集，挂入 `PreLighting`（世界+屏幕链）与 `AfterPostLdr`（可选辐照度调试视图），通过黑板向骨架合成与后处理交出 `scgi_set`、帧参数摘要和室外天空开放度信号；对于 `Post`，坚持**绝不拆坏零拷贝 HDR→LDR→Swapchain 主链**的原则，明确将 Tonemap、SMAA 与未来 `17.6` TAA 稳固在骨架呈现出口，并按实测收益合理归口自动曝光、泛光与校色昼夜的皮肤润色边界。
- **升级三层架构守卫、刷新导读手册与三大场景总收官**：在 `architecture_tests` 中加装自动化红线（骨架层不得反向依赖具体皮肤/衣物模块实现、所有 `FeatureTier::Skin` 不可整包卸载关闭、骨架显式保持紧耦合零抽象税）；把新版 URP 式独立通道范式完整写进 `.agents/docs/阅读路线/` 与《接入指南》；在 Sponza、Emerald Square 与 500 MB `zero_day` 完成 Release 性能/显存基线、全量着色器热重载、106 个远程接口与 Vulkan 验证层 + 同步验证 0 报错总终验。
- **明确不碰什么**：不改动 SCGI 与阴影着色算法（画质专项治理归步骤 16 `16.1`～`16.3`）；不把骨架层的 `Visibility`、`GBuffer`、`Lighting` 合成主壳、`Transparent`、`RayTracing` 底座、`Post` 呈现出口或 `DebugShell` 硬塞进通道抽象；不提前做步骤 17 的雾、夜空、云、雨雪或 TAA。

## 结果

尚未开工（2026-12-18 已立案）。

## 任务与记录

| 编号 | 打算做什么 | 结果 | 记录 |
|---|---|---|---|
| 15.8.1 | 将 `ibl`（单通道）与 `shadow`（三通道：`PreCompute` + `ShadowDepth` + `PreLighting`）迁入皮肤 `RenderFeature`，经黑板发布绑定集并清主干硬连线 | 尚未开工 | 待施工 |
| 15.8.2 | 将 `gi`（SCGI v2 多通道：`PreLighting` + `AfterPostLdr` 调试视图）迁入皮肤 `RenderFeature`，敲定 `post` 皮肤润色与骨架呈现出口边界 | 尚未开工 | 待施工 |
| 15.8.3 | 升级三层架构守卫、刷新全套《阅读路线》与新版《接入指南》，完成 Sponza / Emerald Square / `zero_day` 三场景 Release 与 0 VUID 总终验 | 尚未开工 | 待施工 |

## 详细材料

- **本段施工计划**：[施工计划：皮肤层核心光影迁入范式与三层总收官](施工计划：皮肤层核心光影迁入范式与三层总收官.md)
- **步骤追加总纲**：[施工计划：衣物与皮肤独立渲染通道范式三段拆解](../施工计划：衣物与皮肤独立渲染通道范式三段拆解.md)
- **前置依赖与参考**：[15.7 皮肤层首批 SSAO 与 SSR 迁入独立通道范式](../15.7-皮肤层首批SSAO与SSR迁入独立通道范式/README.md) ｜ [步骤 16：SCGI 与阴影渲染缺陷专项优化](../../16-SCGI与阴影渲染缺陷专项优化/README.md) ｜ [新增渲染功能接入指南](../../../阅读路线/接入指南.md)
