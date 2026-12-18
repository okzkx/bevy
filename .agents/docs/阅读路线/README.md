# 阅读 ash_renderer

这是一份带你一步步读懂 `ash_renderer` 源码的导读路线，不是把所有接口列一遍的参考手册。整个项目包含五百多个 Rust 源文件与近百个 WGSL 着色器，直接扎进目录很容易迷路。**读渲染器代码最管用的办法，是先抓住两根主轴：宏观上认清「基础层（核心直调主干）→ 特性层（核心常驻光影渲染）→ 扩展层（松耦合拔插自然/视觉效果）」三层边界，微观上盯着每一个 GPU 资源问清四件事——谁持有它、谁往里写、谁从里读、什么时候才能安全复用或销毁。** 把这两根主轴串起来，整套代码在脑子里就能拼成一张清晰的地图。

![ash_renderer 渲染主链路总览](_assets/renderer-big-picture.png)

## 渲染器三层架构一眼看懂

为了让基础渲染主干长期顺畅高性能、同时让后续自然天气与风格化特效能随插随拔、互不污染，渲染层在代码和自动测试两个层面都划清了三层边界（加上末段独立调试壳）：

```mermaid
flowchart LR
    S["层 1 · 基础层（ash_render_core + ash_render_base）<br/>Context / Swapchain / FramePool / Uploader / 常驻表池<br/>RayTracing / Visibility / GBuffer / Lighting / Transparent / Post"]
    K["层 2 · 特性层（ash_render_features：5 托管 FeatureTier::Feature + Sky）<br/>RenderFeatureHost + FrameBlackboard（核心常驻不可卸载）<br/>Ibl / Shadow / Gi / Ssao / Reflection"]
    C["层 3 · 扩展层（ash_render_extensions）<br/>URP 式 6 件套 FeatureTier::Extension<br/>10 个 RenderPassEvent 注入点一行插拔（步骤 17 雾/云/夜空/雨雪）"]
    D["末段 · 调试工具壳（ash_render_base 内 2 直管包）<br/>DebugDraw（光源 Gizmo / 描边）+ Overlay（egui / 虚拟鼠标）"]

    S --> K
    K --> C
    S --> D
    S -. "Cargo 编译期硬隔离 + architecture_tests 零反向依赖" .-> C
```

- **层 1 · 基础层（`RenderPackTier::Base`，6 个直管包）**：底层 Vulkan 基础设施、常驻数据表、异步流送底座，以及主帧绘制主干（可选 `RayTracingGpu`、`VisibilityGpu`、`GBufferGpu`、`LightingGpu`、`TransparentGpu` 与零拷贝 HDR→LDR→Swapchain 呈现出口 `PostGpu`）。刻意不套独立通道抽象，坚持强类型静态装配、显式直调、零抽象税。
- **层 2 · 特性层（`FeatureTier::Feature`，5 个核心光影包 + `sky`）**：写实基础光影与屏幕空间系统（`IblFeature`、`ShadowFeature`、`GiFeature`、`SsaoFeature`、`ReflectionFeature`）。与扩展层共用同一套 URP 式 `RenderFeature` + `RenderPass` + `FrameBlackboard` 范式，统一托管于 `RenderFeatureHost` 按依赖序执行，但**核心常驻不可整包关闭或卸载**（内部算法关闭时必须交出有效兜底绑定集），同时继续严守 700 行零豁免红线与静态 ABI 校验。
- **层 3 · 扩展层（`FeatureTier::Extension`，`crates/ash_render_extensions/src/`）**：专为自然天气与风格化视觉效果打造的松耦合插拔层。基于同一套 `RenderFeature` + `RenderPass` 范式、10 个有序 `RenderPassEvent` 注入点与只读 `FrameBlackboard`，6 件套 + 1 行挂载即可生效且 **0 改动核心文件**——默认空表或总开关关闭时零指令零屏障，基础与特性层**禁止反向引用**，且放宽单文件体量束缚（只守单向不污染、零显存泄漏、验证层 0 报错）。
- **末段 · 调试工具壳（`RenderPackTier::DebugShell`，2 个直管包）**：`DebugDrawGpu`（光源 Gizmo、选中描边）与 `OverlayGpu`（egui 与虚拟鼠标），只在呈现前最后叠画，关掉即零耗时。

## 建议的阅读顺序

1. **先读《[概念](概念.md)》**：把三层架构、帧槽、fence（栅栏）、完成票据、屏障、描述符、bindless（无绑定）、indirect（间接绘制）这些反复出现的核心词先弄明白，后面读代码时不用边猜边查。
2. **再看《[路线](路线.md)》**：全项目按数据流向拆成了六段读序，每一段都列出了先看哪些文件、读完应该能答出什么问题。
3. **顺着路线读源码，卡住再翻深读篇**：后面的六篇深读文档是用来帮你理清机制和前后因果的，不能替代直接看代码。
4. **准备写新渲染功能前看《[接入指南](接入指南.md)》**：几分钟选清归属「扩展层 6 件套（1 行挂载）」「特性层同范式常驻包」还是「基础层紧耦合升级」，照清单避开踩坑。

记住一个原则：**源码在前，文档在后。** 代码随时可能继续演进，如果文档里的细节和实际代码有出入，一律以源码和运行日志为准。

## 全套导读篇目

| 文档 | 讲什么内容 | 什么时候看最合适 |
|---|---|---|
| [概念](概念.md) | 源码里反复出现的 15 个核心概念（含三层架构与 URP 式独立通道范式），逐个用白话讲透 | 动身读代码之前 |
| [路线](路线.md) | 六段阅读顺序、每段要看的文件清单、自测问题与最新代码地图 | 动身之前先扫一遍，读代码时随时回来对照 |
| [地基](地基.md) | 程序五大启动块、`CoreRenderPacks`（8 直管包）与 `RenderFeatureHost`（5 特性 + 扩展）统一装配与反序拆除、着色器热重载、同步和屏障 | 读第一、二段时 |
| [数据](数据.md) | 流式 glTF 进场、通用后台线程池、`bcn_worker`、渐进式 Mipmap 流送与延迟回收 | 读第三段时 |
| [绑定](绑定.md) | 描述符自检、模块自声明管线汇总、四张常驻表与着色器按编号取数 | 读第四段时 |
| [可见性](可见性.md) | `ash_shader_compiler` 跨端守卫、视锥/遮挡/LOD/间接绘制链与半分辨率 Hi-Z 金字塔 | 读第五段时 |
| [绘制](绘制.md) | 14 个渲染功能域（6 基础 / 5 托管特性+天空 / 2 调试壳）、10 个 `RenderPassEvent` 注入点与 70 管线/38 集汇总 | 读第六段前半时 |
| [编排](编排.md) | 场景账本、流式上传、无倒手帧循环（`FrameCoreInput` + `FrameBlackboard`）、规范 ①～⑪ 阶段录制与统一通道派发 | 读第六段后半时 |
| [接入指南](接入指南.md) | 三层决策与 URP 式独立通道实战手册：扩展 6 件套、特性常驻三条守则与基础紧耦合边界 | 动手开发新渲染功能前 |

## 阅读时的几个小约定

- **只写符号名，不写代码行号**：代码一改行号就会漂移，而结构体名、函数名和常量名直接全局搜索就能精准定位。
- **区分“现状约束”和“待决”**：文中标“现状约束”的地方，说明代码目前就是这么实现的，不一定代表最佳实践；标“待决”的地方，表示暂时还没定论。
- **路线和深读不重复讲**：《[路线](路线.md)》只负责定阅读顺序和检查点，具体机制拆开放在六篇深读里，同一件事不在两处重复写。
- **发现问题记到清单里**：读代码时如果发现潜在的结构改进点或明确缺陷，统一记进《[待修复清单](../开发步骤/待修复清单/待修复清单.md)》；这个目录只负责帮你把现行代码读明白。

> 核对说明：本套导读已对照步骤 14 及步骤 15（`15.1`～`15.12`：基础 → 特性 → 扩展三层架构与 9 包工作区 Cargo 编译期硬隔离、外部着色器纯热加载与内容哈希磁盘缓存、移除官方渲染依赖与纯数据 `AshMaterial`、`CoreRenderStages` + `FeatureStages` 解耦装配、`RenderFeatureHost` + `FrameBlackboard` + 10 个 `RenderPassEvent` 独立通道范式、5 大核心光影特性全量迁入、`FRAME_STAGES` 单一真源、全仓 700 行零豁免）的现役源码做过全面同步核对。
