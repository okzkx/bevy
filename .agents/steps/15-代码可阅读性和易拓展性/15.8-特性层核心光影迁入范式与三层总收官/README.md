---
schema: agy-steps/v1
kind: segment
id: "15.8"
step: 15
title: 特性层核心光影迁入范式与三层总收官
status: completed
status_label: 收官
summary: 将剩余核心光影特性包 IBL、Shadow（三通道）与 GI（SCGI v2 多通道）全部迁入 FeatureTier::Feature 独立通道范式，敲定 Post 在特性润色与基础呈现出口之间的清晰分工，升级架构守卫锁死三层边界并刷新全套阅读路线与接入指南，在三大正式场景完成全量零回退总收官
research_docs:
  - title: 新增渲染功能接入指南（双轨手册）
    path: ../../../docs/阅读路线/接入指南.md
  - title: SCGI 全景与数据流
    path: ../../../docs/笔记/SCGI/01-全景与数据流.md
  - title: Shadow v2 方向光级联阴影与接触阴影
    path: ../../../docs/笔记/光照与材质/Shadow_v2方向光级联阴影与接触阴影.md
---

# 15.8 特性层核心光影（IBL、Shadow、GI）迁入范式与三层总收官

> 状态：**✅ 已收官**（2026-12-18）｜ 上级：[步骤 15：代码可阅读性和易拓展性](../README.md)

## 计划

本段在 `15.7` 验证跑通特性层通道范式、之后，为后续[步骤 16：SCGI 与阴影渲染缺陷专项优化](../../16-SCGI与阴影渲染缺陷专项优化/README.md)（`16.1`～`16.3`）在独立特性模块内精修画质铺平轨道，把剩余最核心的三块光影特性——天空环境光照（IBL）、方向光级联阴影（Shadow，一功能跨三阶段）与表面缓存全局光照（GI，一功能跨两阶段）——全部收归统一的 `RenderFeature` + `RenderPass` 范式，同时把后处理 `Post` 的“特性润色 vs 基础呈现出口”边界钉死，最后补齐三层架构守卫、全面刷新《阅读路线》和新版《接入指南》，并在三大正式场景完成总收官验收。

- **IBL 与多通道 Shadow 迁入特性范式**：`IblFeature` 在 `PreCompute` 烘焙天空环境贴图并向 `FrameBlackboard` 发布 `ibl_set`；`ShadowFeature` 作为典型多通道特性，在单模块内按需向 `PreCompute`（阴影命令组装）、`ShadowDepth`（级联深度光栅化）与 `PreLighting`（屏幕阴影遮罩）三个注入点投递 Pass，并通过黑板交出 `shadow_set` 与 `shadow_mask_set`，同步移除主干硬连线。
- **多通道 GI 迁入特性范式并敲定 Post 边界**：`GiFeature` 消费基础光追底座产出的只读集，挂入 `PreLighting`（世界+屏幕链）与 `AfterPostLdr`（可选辐照度调试视图），通过黑板向基础合成与后处理交出 `scgi_set`、帧参数摘要和室外天空开放度信号；对于 `Post`，坚持**绝不拆坏零拷贝 HDR→LDR→Swapchain 主链**的原则，明确将 Tonemap、SMAA 与未来 `17.6` TAA 稳固在基础呈现出口，并按实测收益合理归口自动曝光、泛光与校色昼夜的特性润色边界。
- **升级三层架构守卫、刷新导读手册与三大场景总收官**：在 `architecture_tests` 中加装自动化红线（基础层不得反向依赖具体特性/扩展模块实现、所有 `FeatureTier::Feature` 不可整包卸载关闭、基础显式保持紧耦合零抽象税）；把新版 URP 式独立通道范式完整写进 `.agents/docs/阅读路线/` 与《接入指南》；在 Sponza、Emerald Square 与 500 MB `zero_day` 完成 Release 性能/显存基线、全量着色器热重载、106 个远程接口与 Vulkan 验证层 + 同步验证 0 报错总终验。
- **明确不碰什么**：不改动 SCGI 与阴影着色算法（画质专项治理归步骤 16 `16.1`～`16.3`）；不把基础层的 `Visibility`、`GBuffer`、`Lighting` 合成主壳、`Transparent`、`RayTracing` 底座、`Post` 呈现出口或 `DebugShell` 硬塞进通道抽象；不提前做步骤 17 的雾、夜空、云、雨雪或 TAA。

## 结果

本段已按计划全部收官，剩余全部三大核心光影特性（`Ibl`、三通道 `Shadow`、两通道 `Gi`）全部迁入 `FeatureTier::Feature` 独立渲染通道范式，`PostGpu` 明确留在基础零拷贝呈现出口，全仓 11 项自动架构守卫与全套导读全面升级对齐，三大正式场景 Release 基准与 Debug 验证层总终验实现零回退：

- **IBL 与三通道级联阴影迁入特性范式（`15.8.1`，`a59138eff`）**：补齐 `PassExecuteCtx::ensure_timestamp_reached` 与 `RenderFeature::write_segment_trace`；落地 `IblFeature` + `IblBakePass`（`PreCompute` 100，发布 `ibl_set` 与 `ibl_frame_summary`）与三通道 `ShadowFeature`（`ShadowCommandPass` @ `AfterVisibility` 100、`ShadowDepthPass` @ `ShadowDepth` 100、`ShadowScreenRenderPass` @ `PreLighting` 300，发布 `shadow_set` / `shadow_mask_set` 含关影恒亮兜底集）；迁移 `ibl/port/*`、`shadow/port/*` 与 `overlay/tool_window/params.rs` 至 `RenderFeatureHost` 只读查询，删除 `driver/render_loop/prepare/{ibl,shadow}.rs`，清空两包全部主干硬连线。
- **两通道 GI 迁入特性范式并定界零拷贝 `PostGpu` 基础呈现出口（`15.8.2`，`f04110d39`）**：补齐 `on_frame_begin` / `on_slot_ready` / `flush_world_updates` / `wants_rt_mask_alpha_test` / `extract_settings(&mut World)` 与复用容量活跃光源黑板；落地两通道 `GiFeature`（`GiMainPass` @ `PreLighting` 100、`GiDebugViewPass` @ `AfterPostLdr` 100，自管 `GiFrameState` / `auto_volume` 回写 / 天空开放度探针 / 时域收敛与 `scgi_set`、`gi_frame_summary` 发布），删除 `driver/render_loop/prepare/gi.rs` 并清空 GI 全部主干硬连线（`record_pre_lighting` 收敛为 2 行）；实查确认 `Tonemap`/`ColorScope` 直接零拷贝复用 `AutoExposure`/`Bloom` 原始缓冲与目标视图，按 `D4` 原则拍板将 `PostGpu` 归口 `RenderPackTier::Base`（保留零拷贝 HDR→LDR→Swapchain 主链并锚定 `17.6` TAA），同时向 `FrameBlackboard::feature` 只读公布 `exposure_set`/`bloom_set`；至此 `CORE_PACK_MANIFEST` 零特性残留（6 基础 + 2 调试壳），全部 5 核心特性按依赖序（`Ibl → Shadow → Gi → Ssao → Reflection`）统一托管于 `RenderFeatureHost`。
- **三层架构守卫升级、全套导读刷新与三大场景总收官（`15.8.3`，`f0ddb3544`）**：升级 `architecture_tests.rs` 至 11 项自动体检（硬锁 6 基础 + 2 调试壳直管清单、5 核心特性声明 `FeatureTier::Feature` 按依赖序注册、主干/基础通道/视图/面板零硬连线、700 行零豁免与扩展层豁免），刷新 `.agents/docs/阅读路线/` 7 篇受影响文档（10 篇全查 0 断链、0 过期符号）；**429/429 单测全绿、Clippy 0 告警、106/106 BRP、`layout_contract` 70 管线 / 38 描述符集、70/70 着色器热重载与双次缩放重建（8 核心包 + 5 托管特性 + 0 扩展）全过**：
  - **Sponza（103 实例）**：Release GPU p50 `5.198 ms`（15.5 基线 `5.246 ms`）、CPU p50 `2.232 ms`、VRAM `634.2 MiB`（与基线完全一致）；Debug 验证层 GPU p50 `5.057 ms`、VRAM `628.2 MiB`，IBL/Shadow/SSAO/GI 开关与 `view=1` 叠层实测无异常；
  - **Emerald Square（2,476 实例）**：Release GPU p50 `5.336 ms`（基线 `6.025 ms`）、CPU p50 `2.736 ms`、VRAM `2,226.5 MiB`（基线 `2,225.5 MiB`）；Debug 验证层 GPU p50 `7.016 ms`、VRAM `2,311.5 MiB`；
  - **500 MB `zero_day`（7,159 实例）**：Release GPU p50 `4.360 ms`（基线 `5.063 ms`）、CPU p50 `2.071 ms`、VRAM `2,228.5 MiB`（基线 `2,225.8 MiB`）；Debug 验证层全量 7,159 实例与 358 贴图流送通过；
  - 三场景全部默认 LDR 成图视觉核验通过，**Vulkan 核心验证层 + 同步验证 0 VUID / 0 警告**，优雅退出码 0。

## 任务与记录

| 编号 | 打算做什么 | 结果 | 记录 |
|---|---|---|---|
| 15.8.1 | 将 `ibl`（单通道）与 `shadow`（三通道：`AfterVisibility` + `ShadowDepth` + `PreLighting`）迁入特性 `RenderFeature`，经黑板发布绑定集并清主干硬连线 | ✅ 收官：`IblFeature` 与三通道 `ShadowFeature` 落地，删除 `prepare/{ibl,shadow}.rs`，426 单测/0 告警与 Sponza 联合开关/缩窗/70 管线热重载/0 VUID 全绿 | 提交 `a59138eff` |
| 15.8.2 | 将 `gi`（SCGI v2 两通道：`PreLighting` + `AfterPostLdr` 调试视图）迁入特性 `RenderFeature`，敲定 `post` 零拷贝基础呈现出口边界 | ✅ 收官：两通道 `GiFeature` 落地、删除 `prepare/gi.rs`，`PostGpu` 按 `D4` 归口零拷贝基础呈现出口并公布曝光/泛光集，428 单测/0 告警与 Sponza 开关/叠层/缩窗/热重载/0 VUID 全绿 | 提交 `f04110d39` |
| 15.8.3 | 升级三层架构守卫、刷新全套《阅读路线》与新版《接入指南》，完成 Sponza / Emerald Square / `zero_day` 三场景 Release 与 0 VUID 总终验 | ✅ 收官：11 项架构守卫全绿（429 单测/0 告警），10 篇导读 0 断链 0 过期符号，Sponza/Emerald/`zero_day` 三场景 Release 基准、Debug 验证层 0 VUID、106 BRP、70 管线热重载与 LDR 读图全过 | 提交 `f0ddb3544` |

## 详细材料

- **本段施工计划**：[施工计划：特性层核心光影迁入范式与三层总收官](施工计划：特性层核心光影迁入范式与三层总收官.md)
- **步骤追加总纲**：[施工计划：扩展与特性独立渲染通道范式三段拆解](../施工计划：扩展与特性独立渲染通道范式三段拆解.md)
- **前置依赖与参考**：[15.7 特性层首批 SSAO 与 SSR 迁入独立通道范式](../15.7-特性层首批SSAO与SSR迁入独立通道范式/README.md) ｜ [步骤 16：SCGI 与阴影渲染缺陷专项优化](../../16-SCGI与阴影渲染缺陷专项优化/README.md) ｜ [新增渲染功能接入指南](../../../docs/阅读路线/接入指南.md)
