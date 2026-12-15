# SCGI 专题（SCGI v2 现役实现）

> 2026-12-14 随 `12.3` SCGI 全量优化同步更新至 **SCGI v2** 现役架构。

这套笔记讲的是**本工程（`ash_renderer`）里 SCGI v2 的现役实现**，目标是让你拿到源码后迅速理清每一段在做什么、为什么这样分层、读代码的顺序怎么走。SCGI（Surface Cache Global Illumination，表面缓存全局光照）把间接光照算一次、常驻在世界空间的级联表面缓存里，屏幕每帧通过轻量 1/4 消费链读取并融合进主画面。

阅读顺序：先读 [01-全景与数据流](01-全景与数据流.md) 建立整帧流水线，再按 `02 → 06` 顺着数据产生方向阅读（先有级联格子，才有活跃 patch 池；先有辐射估计与世界侧滤波，最后才是屏幕消费、合成融合与控制面）。

## 一条核心不变式

**SCGI 的所有辐照度状态都以世界空间表面缓存为准，屏幕只是每帧消费缓存的窗口。** 相机移动不破坏既有缓存内容，只通过 2 体素对齐的环形滚动回收离开覆盖区的边界槽位，并用优先级主动轮转 + 1/4 屏幕时域重投影平滑衔接新露出表面。

## 阅读路径

| 顺序 | 笔记 | 读完能回答 |
|---|---|---|
| 1 | [01-全景与数据流](01-全景与数据流.md) | SCGI v2 一帧有哪些 pass、GPU-driven Indirect 怎么驱动、5 段 GPU 计时怎么划界、三层显存与四层模块怎么分工 |
| 2 | [02-Volume与cell格子系统](02-Volume与cell格子系统.md) | 级联/体素/16 八面体正交旋转桶怎么算、户外自适应 256–512 m 怎么扩展、2 体素对齐滚动与外缘 10% 淡出怎么工作 |
| 3 | [03-patch池与生命周期](03-patch池与生命周期.md) | 活跃表 `active_patches` + 3 阶段 `defrag` 怎么消空转、心跳淘汰与反遮挡历史种子怎么防止闪变和拖影 |
| 4 | [04-辐照度估计](04-辐照度估计.md) | 余弦加权半球 + 无振铃 SH（`E=πL`）、IBL 天空采样、1-hit 硬件阴影射线、自发光并行构建 + Veach MIS、聚光灯采样、单层方差引导收敛与主动轮转 |
| 5 | [05-屏幕消费链](05-屏幕消费链.md) | 1/4 Guide Pass、全彩 3×RGBA8 L1、`screen_gather` v2、1/4 SVGF-lite 时域重投影、À-Trous 去噪、锐边兜底上采样、Lagarde 间接高光遮蔽融合 |
| 6 | [06-调试视图与质量档](06-调试视图与质量档.md) | 17 个调试视图与 7 个 BRP 方法、`GI_PARAM_RANGES` 同源校验、四档画质画像与实测性能/复现口径 |

## 源码地图（四层模块化架构）

路径均相对 `ash_renderer/`；`passes/gi/` 按 **config → resources → passes → port** 四层组织，单文件全部 `< 600` 行，`render/mod.rs` 对外 GI 重出口收口至 10 个。

| 层 | 文件 | 职责 |
|---|---|---|
| 自治入口 | `src/render/passes/gi/gi_gpu.rs` | `GiStage` / `GiGpu` 生命周期、`maybe_adapt_volume`、`ui_snapshot` |
| 配置层 `config/` | `settings.rs`、`quality.rs`、`gate.rs`、`volume.rs` | `GiSettings`、`GI_PARAM_RANGES` 唯一范围真源、四档画像、真收敛冻结门控、级联与户外自适应算法 |
| 资源层 `resources/` | `table_schema.rs`、`table.rs`、`uniforms.rs`、`targets.rs`、`targets_io.rs`、`pipelines.rs` | 20 绑定 `DEVICE_LOCAL` 表面缓存表、类型化 UBO 编解码、17 绑定 16 静态路由双缓冲 `ScgiTargets`、全套管线配方 |
| 执行层 `passes/` | `scheduler.rs`、`frame_draw.rs`、`world_prep.rs`、`emissive.rs`、`estimation.rs`、`world_filter.rs`、`screen_chain.rs`、`debug_view.rs` | 帧门控与预算编排、6 组独立 pass 录制束、18 位 5 段 GPU timestamp 落点 |
| 控制面 `port/` | `commands.rs`、`stats.rs`、`census.rs`、`estimate_probe.rs` | 7 个 BRP 方法（`gi_set`/`gi_stats`/`gi_dump`/`gi_census`/`scgi_stats`/`scgi_low_probe`/`gi_estimate_probe`），零手写偏移 |
| 公共着色器 | `shaders/common/{gi_cell,gi_sampling,gi_lookup,gi_ring,gi_compression,gi_bounce,gi_emissive,gi_light_sample,octahedral,raytracing_alpha}.wgsl` | 格子与正交旋转桶代数、R2/IGN 采样、全彩 RGB L1 编解码、MASK 透光求交封装 |
| GI pass 着色器 | `shaders/scene/gi/{scrolling,eviction,defrag,patch_alloc,emissive_plan,emissive_build,light_sampling,estimation,bounce_alloc,spatial_filter,temporal_filter,screen_guide,screen_gather,screen_temporal,denoise,upsample,patch_view,patch_marker}.wgsl` | 18 个 compute/图形着色器（世界准备 → 估计 → 世界滤波 → 1/4 屏幕消费链 → 调试视图） |
| 合成注入 | `shaders/scene/gbuffer/gbuffer_composite.wgsl` | SCGI 漫反射替换、`gi_intensity`、理顺后 `micro_ao` 与 Lagarde 间接高光遮蔽（D6） |

## 关联参考

- Unity 对照背景：[Unity SCGI 实现](../光照与材质/Unity%20SCGI%20实现.md)、[SCGI 间接光注入端](../光照与材质/SCGI间接光注入端.md)。
- 12.3 全量重写施工与核销：[SCGI 全局光照功能流程导读](../../开发步骤/12-架构解耦与体验性能优化/12.3-SCGI全量优化/SCGI全局光照功能流程导读.md)、[12.3.8 判定线核销与压测报告](../../开发步骤/12-架构解耦与体验性能优化/12.3-SCGI全量优化/12.3.8-判定线核销与压测报告.md)。
