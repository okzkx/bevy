---
schema: agy-steps/v1
kind: segment
id: "15.4"
step: 15
title: 热点大文件解耦与重复逻辑下沉复用
status: completed
status_label: 收官
summary: 在 common 下沉通用优先级后台线程池 PriorityWorkerPool 并迁移 BCn 与流式 glTF 双后台工人，按单一职责拆分千行流式 glTF 管理器与其余 6 个跨层热点大文件，彻底清空 architecture_tests 中的历史超限豁免清单（100% 核心/基础/特性/宿主生产文件 ≤ 700 行），并拉齐全部 14 个渲染功能包三层归属白话名片；413 单测、0 告警与 Sponza（含光源 Gizmo 实机开关）0 VUID 读图全绿收官
---

# 15.4 热点大文件解耦与重复逻辑下沉复用

> 状态：**✅ 收官**（2026-12-17，已完成 413 项单元测试、全仓零历史体量豁免门禁、0 告警严格检查与 Sponza 含光源 Gizmo 实机开关、Vulkan 验证层 + 同步验证及 LDR 读图验收并合入主干）｜ 上级：[步骤 15：代码可阅读性和易拓展性](../README.md)

## 计划

把步骤 14 后膨胀的热点大文件与历史超限遗留逐一按单一职责拆清，下沉跨模块重复出现的优先级后台工人框架，并把全部 14 个渲染功能包的“基础 / 特性 / 工具壳”归属写进模块名片，让阅读源码不再碰到千行巨石或猜测某模块属于哪一层：

- **通用优先级后台工作线程池下沉与流式 glTF 管理器拆解（`15.4.1`）**：在最底层公共区抽离带优先队列、每线程本地态与优雅退出的通用后台线程池，让纹理异步压缩和流式 glTF 双工人直接复用同一套调度框架；把千行流式 glTF 管理器拆分为“JSON 骨架构建”“后台解析工人”与“主线状态协调”三个职责单一文件。
- **驱动上传准备、调试绘备料与实体检查器解耦（`15.4.2`）**：拆开驱动上传准备里的渐进 Mip 升降级调度与多处重复 BCn 图片组装样板；拆开调试绘备料中的光源 Gizmo/自发光收集缓存与点选描边；把实体详情面板中偏重的只读 GPU 资源检查器拆成独立子模块，保持调试界面零 Vulkan 依赖。
- **清零剩余历史体量豁免并拉齐 14 功能包三层名片（`15.4.3`）**：拆清实例表诊断回读环、Hi-Z 数学纯函数、可见性诊断采样与超长单测文件，将架构守卫中的历史超限白名单彻底清零（基础/特性/宿主生产文件全数落回 700 行以内），并为全部 14 个渲染功能包统一补齐三层归属、规范阶段号、输入输出与关闭态表现的白话名片。
- **明确不碰什么**：不改变流式加载、Mip 升降级、光源 Gizmo 与点选描边的外部行为与远程接口契约；不改动默认画质参数；不扩大 `overlay/` 依赖边界。

## 结果

本段已全部落地并通过 **413 项单元测试**（含零豁免 700 行体量红线）、零告警检查与 Sponza 验证层实机验收：

- **公共后台工人下沉，流式 glTF 千行热点瘦身约七成**：新增 `common/priority_worker_pool.rs`（最小堆优先级 + FIFO 序列防饥饿 + `Drop` 自动停机并附 2 项并发单测）；`driver/assets/bcn_worker.rs` 直接复用该线程池删去约百行锁与条件变量样板；1,028 行的 `gltf_stream_manager.rs` 拆分为 `gltf_skeleton_builder.rs`、`gltf_stream_workers.rs` 与约 280 行的主调度文件，并从超限白名单移除。
- **驱动上传、调试绘备料与实体检查器边界清晰**：`driver/upload/prepare.rs` 拆出 `mip_schedule.rs` 并合并 4 处重复的 `build_bcn_ready_image` 组装块；`driver/render_loop/prepare/debug_draw.rs` 拆为目录 `debug_draw/{mod.rs, light_gizmos.rs}`；`overlay/tool_window/entity_tree/details.rs` 拆出 `gpu_inspector.rs`（继续保持零 Vulkan 依赖）。
- **历史体量白名单彻底清零，14 个功能包名片全部对齐三层架构**：拆出 `render/resident/tables/visibility_ring_ops.rs`、`render/passes/visibility/resources/hiz_math.rs`（含 5 项单测）、`render/passes/visibility/passes/diag_sampler.rs`（含 5 项单测）及 `instance_ledger_tests.rs`，正式将 `architecture_tests.rs` 中的 `GRANDFATHERED_HOTSPOT_LIMITS` 清空为 `&[]`——全仓所有非扩展层、非纯测试生产文件均已硬控在 700 行内；全部 14 个 `render/passes/*/mod.rs` 顶部注释统一写清「层 1 · 基础层 / 层 2 · 特性层 / 末段调试工具壳」、规范阶段 ①～⑪、输入输出及关闭态零耗时说明。
- **实机验证层与视觉验收零回退**：
  - Sponza 开启 Vulkan 验证层 + 同步验证：103/103 网格与 69/69 全清贴图秒级流式进场（骨架耗时 `10.86 ms`，全清升级 68 张、降级 0 张），106 个远程接口与 70 管线 / 38 描述符集全对，GPU 中位耗时 `5.978 ms`。
  - 通过远程接口实时开/关光源 Gizmo 验证新拆分的 `debug_draw/light_gizmos.rs` 链路：开启后实测绘制 `directional_count=1, badges_drawn=1, line_segments=53, line_vertices=106, truncated=false`，关闭后干净收起；LDR 实机读图画质与上段完全一致，验证层与同步验证 **0 报错**、退出码 `0`。

## 任务与记录

| 编号 | 打算做什么 | 结果 | 记录 |
|---|---|---|---|
| 15.4.1 | 下沉通用优先级后台工作线程池，迁移 BCn 与流式 glTF 工人并拆解千行流式 glTF 管理器 | 已完成：新增 `common/priority_worker_pool.rs` 并在 `bcn_worker.rs` 与 `gltf_stream_workers.rs` 复用，拆分 `gltf_skeleton_builder.rs` 与瘦身主管理器，移除该文件超限豁免；413 单测与 0 告警通过 | 见 `15.4.1` 提交正文（`5a5dba32d`） |
| 15.4.2 | 拆分驱动上传准备、调试绘备料与实体详情 GPU 检查器热点文件 | 已完成：拆出 `driver/upload/mip_schedule.rs` 合并重复贴图组装、拆目录 `prepare/debug_draw/`、拆出 `entity_tree/gpu_inspector.rs`，移除上传准备超限豁免；413 单测与 0 告警通过 | 见 `15.4.2` 提交正文（`ae9a9f828`） |
| 15.4.3 | 拆清剩余渲染热点大文件、清空历史体量白名单并拉齐 14 功能包三层名片 | 已完成：拆出 `visibility_ring_ops.rs`、`hiz_math.rs`、`diag_sampler.rs` 与 `instance_ledger_tests.rs`，清空 `GRANDFATHERED_HOTSPOT_LIMITS`，14 个功能包模块名片全面对齐三层规范；413 单测、0 告警与 Sponza（含光源 Gizmo 开关）0 VUID 实机读图全过 | 见 `15.4.3` 提交正文（`11ae4ad01`） |

## 详细材料

- **步骤施工计划**：[施工计划：代码可阅读性和易拓展性](../施工计划：代码可阅读性和易拓展性.md)
- **上级入口与规范**：[步骤 15 README](../README.md) ｜ [学习目标实现步骤](../../学习目标实现步骤.md) ｜ [AI 代码生成规范](../../../../rules/代码生成规范.md)
