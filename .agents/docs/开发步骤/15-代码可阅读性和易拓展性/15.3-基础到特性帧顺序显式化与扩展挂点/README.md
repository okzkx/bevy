---
schema: agy-steps/v1
kind: segment
id: "15.3"
step: 15
title: 基础到特性帧顺序显式化与扩展挂点
status: completed
status_label: 收官
summary: 建立 ①～⑪ 单一帧阶段元数据真源 FRAME_STAGES 并重排单调递增 T0–T23 GPU 时间戳（关闭可选段自动补齐占位、零 NOT_READY），模块化拆解整帧录制与显式核心附件布局迁移并在四边界接入 EffectSlot 挂点，彻底删除帧循环 FeaturePrepCtx/RecordCtx 五层倒手并以强类型子阶段锁定基础到特性备料序；411 单测、0 告警与 Sponza（含四功能热开关）及 Emerald Square 验证层实机读图全绿收官
---

# 15.3 基础到特性帧顺序显式化与扩展挂点

> 状态：**✅ 收官**（2026-12-17，已完成 411 项单元测试、0 告警编译检查与 Sponza 含 GI/SSAO/SSR/Shadow 实时热关开测试、Emerald Square 2,476 实例开启 Vulkan 验证层 + 同步验证及 LDR 读图验收并合入主干）｜ 上级：[步骤 15：代码可阅读性和易拓展性](../README.md)

## 计划

把“基础核心 → 特性（CSM / GI / IBL / SSAO / SSR / Post）”整帧主链打磨成一眼读懂的显式阶段目录，消除四处分裂的阶段顺序表与五层参数倒手，并把四类松耦合扩展挂点优雅接进主干：

- **帧阶段规范定名与单一真源（`15.3.1`）**：彻底告别 `④.5 / ④.6 / ④.65 / ⑤.1 / ⑤.2` 补丁编号，建立唯一帧阶段元数据真源表，集中维护 ①～⑪ 语义顺序、三层归属、父子分组、开关控制、详情跳转页与 GPU 读数提取；把 `gpu_timer.rs` 的 24 位时间戳重排为严格按真实执行序单调递增的编号，并在打点器中内置游标自动补齐被跳过的可选子段占位戳，同步让 `frame_trace.rs`、`apply_frame_trace` 与 Egui「渲染管线」总览页直接消费同一张表（同时保持既有性能统计与远程接口字段 100% 向后兼容）。
- **显式核心目标流转、模块化录制与四挂点接入（`15.3.2`）**：集中收拢五类核心附件（交换链、主深度、G-buffer 四图、HDR、LDR）的布局迁移与阶段边界契约，把 435 行单函数 `record_frame.rs` 拆成清晰的 `stage_01`～`stage_11` 与四挂点派发，在 `PreLighting / PostOpaqueAtmosphere / PostTransparent / PostTonemap` 四个稳定边界接入 `EffectRegistry`（空注册表零指令、零屏障）。
- **帧备料解耦与消除五层参数倒手（`15.3.3`）**：重整 `FrameInput` 借用分层，彻底砍掉 `FeaturePrepCtx`、`RecordCtx` 以及帧循环里的长段手动解构重装代码；用强类型子阶段凭证静态锁定“基础光追 `ray_set` 先就绪 → 特性 GI/阴影消费 → 基础主帧 UBO 汇总”的先后顺序，并提取公共门控辅助、拆分 CSM 深度与屏幕阴影遮罩两项独立追踪结论。
- **明确不碰什么**：不造运行时动态依赖图或虚拟显存别名池；不改动既有物理着色顺序与默认画质参数；不破坏既有 106 个远程控制接口与 `perf_stats` JSON 键名。

## 结果

本段已全部落地并通过 **411 项单元测试**、零告警严格检查，以及 Sponza（含四功能实时开关切换）与 Emerald Square 双场景实机验证层验收：

- **单一真源统管全部阶段与 24 位递增时间戳**：新增 `render/stats/frame_stages.rs`（`FRAME_STAGES`，共 30 行覆盖 ①～⑪ 与 10 项前置计算/5 项合成后处理子步骤，补全屏幕阴影遮罩与调试叠层追踪，彻底清零小数补丁号）；重排 `TimestampPoint`（T0..T23）为严格执行序并由 `FrameMark` 游标自动补齐跳过的可选段占位槽；`pipeline_overview.rs` 删除 255 行重复规格表（文件体量由 680 行缩至 375 行）并新增「基础 / 特性 / 工具」分层标签。
- **整帧录制一眼可读，四类扩展挂点零开销接通**：新增 `render/frame/frame_targets.rs` 显式列出 5 类核心附件跨 ①～⑪ 与四挂点的布局流向并收拢进场/HDR/出场屏障；`record_frame.rs` 主入口收敛为清晰自顶向下的阶段目录；透明前向结束后立即归还深度只读布局，确保 `PostTransparent` 与 Hi-Z 均见一致只读深度；四挂点在空注册表或关闭总开关时于快判分支直接返回，零 GPU 指令零屏障。
- **五层参数倒手彻底清零，基础→特性顺序编译期锁死**：`FrameInput` 按三层与借用生命周期重组为 `FrameCoreInput` + 同级 `ray_tracing`/`transparent`，`FeaturePrepCtx`、`RecordCtx` 与 `draw_frame.rs` 中 75 行手动搬运全部删除；`feature_stage.rs` 拆为 `prep_phase_a_ray_tracing -> RayTracingReady` → `prep_phase_b_feature_lighting_and_frame_ubo(&RayTracingReady)` → `prep_phase_c_visibility_and_draws(&RayTracingReady)`，由类型系统静态防错；屏幕阴影遮罩追踪与 CSM 深度解耦独立上报。
- **双场景实机、热关开与视觉验收零回退**：
  - Sponza 开启 Vulkan 验证层 + 同步验证：103/103 网格与 69/69 全清贴图加载完成，106 个远程接口与 70 管线 / 38 描述符集全对，GPU 中位耗时 `5.921 ms`（与 `15.2` 持平）；实时经远程接口同时关闭 GI / SSAO / SSR / Shadow 后连续采样百余帧无一 `NOT_READY`、计时平滑回落并恢复正常；洁净基线 LDR 读图确认画质与上段完全一致，验证层与同步验证 **0 报错**、退出码 `0`。
  - Emerald Square（`EmeraldSquare_Day.gltf`，2,476 实例、252 贴图、含透明前向）在开启验证层 + 同步验证下流畅进场并测得 `gpu_transparent_ms p50 = 0.058 ms`，LDR 读图街景/天空/建筑完整无异常，验证层与同步验证 **0 报错**、退出码 `0`。

## 任务与记录

| 编号 | 打算做什么 | 结果 | 记录 |
|---|---|---|---|
| 15.3.1 | 建立 ①～⑪ 单一帧阶段元数据真源，重排单调递增 24 位时间戳并统合面板与追踪 | 已完成：新增 `FRAME_STAGES` 单一真源、`TimestampPoint` 严格递增重排与 `FrameMark` 游标自动防 `NOT_READY`，删除面板 255 行重复规格表；410 单测与 0 告警通过 | 见 `15.3.1` 提交正文（`bdcbc498b`） |
| 15.3.2 | 显式收拢核心渲染目标布局流转、模块化拆解整帧录制并接入四个扩展挂点 | 已完成：新增 `frame_targets.rs` 显式目标生命周期与屏障辅助，`record_frame.rs` 拆成 `stage_01`～`stage_11` 并接通全部四类 `EffectSlot`（空表零开销）；410 单测与 0 告警通过 | 见 `15.3.2` 提交正文（`6cb5b3040`） |
| 15.3.3 | 消除帧循环五层参数倒手，类型化基础到特性备料顺序并提取公共门控辅助 | 已完成：重组 `FrameCoreInput` 并删除 `FeaturePrepCtx` / `RecordCtx` 与 75 行搬运代码，以 `RayTracingReady` 静态锁定备料顺序并独立拆分屏幕阴影追踪；411 单测、0 告警与 Sponza/Emerald Square 双场景 0 VUID 实机读图全过 | 见 `15.3.3` 提交正文（`64a2b7fa7`） |

## 详细材料

- **步骤施工计划**：[施工计划：代码可阅读性和易拓展性](../施工计划：代码可阅读性和易拓展性.md)
- **上级入口与规范**：[步骤 15 README](../README.md) ｜ [学习目标实现步骤](../../学习目标实现步骤.md) ｜ [AI 代码生成规范](../../../../rules/代码生成规范.md)
