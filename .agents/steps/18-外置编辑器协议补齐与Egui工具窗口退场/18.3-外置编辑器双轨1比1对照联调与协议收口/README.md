---
schema: agy-steps/v1
kind: segment
id: "18.3"
step_id: 18
title: 外置编辑器双轨1比1对照联调与协议收口
status: completed
status_label: 收官
summary: 保留原 Egui 16 页工具窗口作为标尺，使用独立 Tauri 桌面版 ash-editor.exe 与 AGY 插件直连真实 ash_renderer (:15702) 完成 16 页全量 BRP 联调与 Zero Day 万级实体热切，现场定位并收口 4 处前后端字段协议分歧与 diag_gate_set 别名兼容，Vulkan 验证层与同步验证 0 报错
updated_at: "2026-12-22"
---

# 18.3 外置编辑器双轨 1:1 对照联调与协议收口

> 状态：**✅ 收官**（2026-12-22）｜ 所属步骤：[步骤 18 README](../README.md)

## 计划

在保留窗口内原 Egui 16 页工具窗口的前提下，用独立仓库 `F:\okzkx\agy-scenes` 产出的 Tauri 桌面程序 `ash-editor.exe` 与纯 Rust AGY 插件直连真实 `ash_renderer`（`:15702` Debug）进行全量双轨对账，核销全部 16 个页面的读写协议、万级实体树与 64×64 贴图缩略图、8Hz 颜色示波器、着色器热重载与场景热切，并修复联调暴露的所有协议边角分歧。

## 结果

实机联调全部核销通过，**0 VUID / 0 SYNC-HAZARD**，已具备安全进入 `18.4` 退场 Egui 工具窗口的全部前提：

### 一、联调现场发现并收口的协议边界问题

1. **`diag_gate_set` 参数字段对齐**：外置编辑器初版发送 `{ active: bool }`，而 `ash_remote` 规范字段为 `enabled`。已在外置编辑器侧统一改为 `enabled`，同时在 `ash_remote/src/features/cull.rs` 补充 `#[serde(alias = "active")]` 增强兼容并加单测固化。
2. **`scene_tree` 增量/搜索返回字段对齐**：`ash_remote` 懒展开/搜索模式返回 `items` 与 `ancestors_bits`，已在外置编辑器 `EntityHierarchySidebar.tsx` 对齐并在 16,089 实体 `Zero Day` 上实测秒出根节点与网格过滤列表。
3. **`entity_details` 结构化字段对齐**：完整对齐 `exists`、`children_count`、`subtree_renderable_count`、`local`（YXZ 欧拉角）、`global_translation`、`material_card`、`textures`、`light_card`、`gpu_resources` 与 `components`，在 `Zero Day` 实机 `Mesh.3177.0`（`428v0`）上验证 `base_color` / `metallic_roughness` 64×64 PNG 缩略图真实渲染（`Rgba8UnormSrgb`，22 KB Base64）。
4. **`monitor_history` 内部池显存口径对齐**：外置编辑器 600s 趋势图自动汇总 `internal.{mesh_vertex_used, mesh_index_used, image_resident_bytes}`，与 `VK_EXT_memory_budget` 双曲线同步展示。

### 二、16 页功能迁移核销对照表（`:15702` Debug 实机核验）

| # | 原 Egui 工具页 | 外置编辑器专题 / 位置 | 核心 BRP 接口实测结果 | 核销状态 |
|---|---|---|---|---|
| 1 | 管线总览 | 管线与渲染 → 管线总览 & 热重载 | `pipeline_trace`（30 阶段 / 5 托管通道 / 实时 GPU 2.05–3.95 ms）、`shader_reload`（`ok=true`） | ✅ 通过 |
| 2 | 着色模式 | 管线与渲染 → 着色模式 | `render_settings_get`（`mode=filament`）+ `set_render_mode`（13 态全覆盖） | ✅ 通过 |
| 3 | 程序化天空盒 | 管线与渲染 → 程序化天空盒 | `render_settings_get.sky` + `sky_set` / `uniform_sky_set` | ✅ 通过 |
| 4 | 直接光方向 | 管线与渲染 → 直接光方向 | `sun_set { elevation_deg: 48, all_lights: true }` + `axis_gizmo_get/set` 开关回读通过 | ✅ 通过 |
| 5 | 光线求交 (RT) | 管线与渲染 → 光线求交 | `ray_tracing_stats` + `ray_tracing_set` + `render_settings_get.ray_tracing` | ✅ 通过 |
| 6 | 剔除与 LOD | 管线与渲染 → 剔除与 LOD | `editor_snapshot { sections: ["cull"], renew_diag_lease_secs: 10 }` + `diag_gate_set`（10s 租约开启与显式释放实测 `remaining=10.0 → false`） | ✅ 通过 |
| 7 | 级联阴影 | 管线与渲染 → 级联阴影 | `render_settings_get.shadow`（`quality=medium`）+ `shadow_set` / `shadow_stats` | ✅ 通过 |
| 8 | 全局光照 (IBL/SCGI) | 管线与渲染 → 全局光照 | `render_settings_get.{ibl, gi}` + `gi_set` / `ibl_set`（GI→IBL 自动联动 + 17 调试视图） | ✅ 通过 |
| 9 | 环境光遮蔽 (SSAO) | 管线与渲染 → 环境光遮蔽 | `render_settings_get.ssao` + `ssao_set` | ✅ 通过 |
| 10 | 屏幕空间反射 (SSR) | 管线与渲染 → 屏幕空间反射 | `render_settings_get.ssr` + `ssr_set` | ✅ 通过 |
| 11 | 后处理 (Bloom/SMAA) | 管线与渲染 → 后处理 | `render_settings_get.{bloom, smaa}` + `bloom_set` / `smaa_set` | ✅ 通过 |
| 12 | 颜色校验 | 色彩与光影 → 示波器 / 曝光 / 校色 / 预设 | `color_scope_set/get` 实测 `magic_ok=true`, A/C 域 256-bin + CbCr 4096 点全出，关闭即停采 | ✅ 通过 |
| 13 | 相机控制 | 管线与渲染 → 相机控制 & 虚拟光标 | `camera_get` / `set_camera` / `camera_set_mode` / `virtual_cursor_*` | ✅ 通过 |
| 14 | 实体层级树 | 实体与检查器 → 虚拟滚动树 + 检查器 | `Zero Day` 实测 `16,089` 总实体 / `15,669` 有效节点，`lazy=true` 仅返 3 顶层节点，`entity_details` + `texture_thumbnail` + `ancestors_of` 全过 | ✅ 通过 |
| 15 | 帧统计 | 性能与监控 → 帧统计 | `perf_stats` / `chunk_census` / `workload` / `editor_snapshot`（实测 `66.46 FPS`） | ✅ 通过 |
| 16 | 持续监控 | 性能与监控 → 600s 趋势 & 流送同步 | `monitor_history`（增量游标与 `internal` 显存池）+ `frame_sync` + `streaming_set` | ✅ 通过 |

### 三、真机验证数据摘要

- **自定义 BRP 方法总数**：`rpc.discover` 实测 **116 项**；
- **零重启热切**：`Sponza` → `unload_world` → `load_world("zero_day/zero_day_measure_one.glb")`（16,089 实体）全通；
- **桌面外置编辑器在线实拍**：真实 `ash-editor.exe` 连 `:15702` 完成「管线与渲染」「实体与检查器」双页 `PrintWindow` 目视验收，`WM_CLOSE` 分别于 **71 ms** 与 **66 ms** 零残留退出；
- **Vulkan 验证层 + 同步验证**：全程 **0 VUID / 0 SYNC-HAZARD**。
