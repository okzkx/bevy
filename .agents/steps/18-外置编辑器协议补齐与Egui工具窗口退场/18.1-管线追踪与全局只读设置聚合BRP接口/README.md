---
schema: agy-steps/v1
kind: segment
step: 18
id: "18.1"
title: 管线追踪与全局只读设置聚合BRP接口
status: completed
status_label: 收官
summary: 补齐管线链追踪（pipeline_trace）、全局只读渲染设置（render_settings_get）、按页签聚合快照与版本心跳（editor_snapshot）、600s 监控历史（monitor_history）、剔除诊断 10 秒租约门控（diag_gate_set）、方向光全选写回与视口坐标盘开关（axis_gizmo_get/set）等 7 项 BRP 接口，100% 兼容既有 107 接口
updated_at: "2026-12-21"
plan_doc: ../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md
tasks:
  - id: "18.1.1"
    title: 管线追踪与全局只读设置接口（pipeline_trace / render_settings_get）
    status: completed
    commit: 3b21a434a
  - id: "18.1.2"
    title: 按需聚合快照与 600 秒监控历史接口（editor_snapshot / monitor_history）
    status: completed
    commit: 17fb2a0fe
  - id: "18.1.3"
    title: 诊断 10 秒租约门控、全方向光与坐标盘开关及方法守卫更新
    status: completed
    commit: 9a6f73691
---

# 18.1：管线追踪与全局只读设置聚合 BRP 接口

> 状态：**✅ 收官** ｜ 所属步骤：[步骤 18 README](../README.md) ｜ 施工计划：[四段拆解施工计划](../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md)

## 计划

补齐外置编辑器接管“管线总览 + 11 个渲染功能页 + 相机 + 性能监控”所需的只读、聚合与远程门控 BRP 接口，同时严格守住既有 107 个接口的向后兼容，不改画质算法、不删 Egui 代码。

## 任务与记录

| 小步 | 做什么 | 提交 | 状态 |
|---|---|---|---|
| `18.1.1` | 新增 `pipeline_trace`（消费 `FRAME_STAGES` 单一真源输出 ①～⑪ 与 `feature_passes`）与无副作用 `render_settings_get` 全量设置只读口 | `3b21a434a` | ✅ 完成 |
| `18.1.2` | 新增按需聚合快照与版本心跳 `editor_snapshot`（单次打包当前激活页所需区块）及 600 秒时间序列 `monitor_history` | `17fb2a0fe` | ✅ 完成 |
| `18.1.3` | 落地 D1 10 秒诊断租约门控（`diag_gate_set` + `editor_snapshot` 续租）、`sun_set` 全方向光选项、`AxisGizmoSettings` 下沉至 `ash_scene` 与 `axis_gizmo_get/set` | `9a6f73691` | ✅ 完成 |

## 结果

本段已全部完成并通过验证：
- **新增 7 项 BRP 方法（总数 107 → 114，既有 107 接口零破坏）**：`ash_renderer/pipeline_trace`、`ash_renderer/render_settings_get`、`ash_renderer/editor_snapshot`、`ash_renderer/monitor_history`、`ash_renderer/diag_gate_set`、`ash_renderer/axis_gizmo_get`、`ash_renderer/axis_gizmo_set`，另扩展 `sun_set` 支持 `all_lights: bool`。
- **实测验收**：5 包共 258 项单测与全仓跨包架构/700 行体量守卫全绿（`ash_overlay` 24、`ash_remote` 10、`ash_render_base` 80、`ash_renderer` 61、`ash_scene` 83）；`cargo clippy -p ash_remote --all-targets --no-deps -- -D warnings` 零告警。
