---
schema: agy-steps/v1
kind: segment
step: 18
id: "18.1"
title: 管线追踪与全局只读设置聚合BRP接口
status: in_progress
status_label: 施工中
summary: 补齐管线链追踪（pipeline_trace）、全局只读渲染设置（render_settings_get）、按页签聚合快照与版本心跳（editor_snapshot）、600s 监控历史（monitor_history）、剔除诊断 10 秒租约门控（diag_gate_set）、方向光全选写回与视口坐标盘开关（axis_gizmo_get/set）等 BRP 缺口，100% 兼容既有 107 接口
updated_at: "2026-12-21"
plan_doc: ../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md
tasks:
  - id: "18.1.1"
    title: 管线追踪与全局只读设置接口（pipeline_trace / render_settings_get）
    status: in_progress
  - id: "18.1.2"
    title: 按需聚合快照与 600 秒监控历史接口（editor_snapshot / monitor_history）
    status: pending
  - id: "18.1.3"
    title: 诊断 10 秒租约门控、全方向光与坐标盘开关及方法守卫更新
    status: pending
---

# 18.1：管线追踪与全局只读设置聚合 BRP 接口

> 状态：**🔄 施工中** ｜ 所属步骤：[步骤 18 README](../README.md) ｜ 施工计划：[四段拆解施工计划](../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md)

## 计划

用大白话说，本段把外置编辑器接管“管线总览 + 11 个渲染功能页 + 相机 + 性能监控”所需的只读、聚合与远程门控 BRP 接口一次补齐，同时严格守住既有 107 个接口的向后兼容，不改画质算法、不删 Egui 代码：

- `18.1.1`：新增 `ash_renderer/pipeline_trace`（基于 `FRAME_STAGES` 单一真源输出 ①～⑪ 阶段结构、录制态/原因/GPU 毫秒、开关绑定及 `feature_passes` 托管通道）与 `ash_renderer/render_settings_get`（无副作用一次返回全部渲染配置当前值）。
- `18.1.2`：新增 `ash_renderer/editor_snapshot`（按 `sections[]` 按需打包当前激活页所需区块并附带轻量版本号心跳）与 `ash_renderer/monitor_history`（按 `since_elapsed`/`span_secs` 增量或窗口返回 600 秒监控历史序列）。
- `18.1.3`：为 `CullDiagnostics` 补齐 10 秒心跳租约门控（`ash_renderer/diag_gate_set`）、为 `sun_set` 补齐可选 `all_lights: bool`、将 `AxisGizmoSettings` 下沉至 `ash_scene` 并提供 `axis_gizmo_get` / `axis_gizmo_set`，更新 `ash_remote` 方法清单单测守卫。

## 任务与记录

| 小步 | 做什么 | 提交 | 状态 |
|---|---|---|---|
| `18.1.1` | 管线追踪与全局只读设置接口 | 待提交 | 🔄 进行中 |
| `18.1.2` | 按需聚合快照与 600 秒监控历史接口 | 待提交 | ⬜ 待开工 |
| `18.1.3` | 诊断租约门控、全方向光与坐标盘开关 | 待提交 | ⬜ 待开工 |

## 结果

施工中。
