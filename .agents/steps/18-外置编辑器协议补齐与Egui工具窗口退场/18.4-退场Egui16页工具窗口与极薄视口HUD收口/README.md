---
schema: agy-steps/v1
kind: segment
id: "18.4"
step_id: 18
title: 退场Egui16页工具窗口与极薄视口HUD收口
status: completed
status_label: 收官
summary: 抽离独立 0.5s 监控采样系统至 AshDriverPlugin、删除 ash_overlay 内全部 16 页 tool_window 与 selection_pill/egui_input，瘦身 79.6%（41 文件约 8,950 行 → 9 文件 1,825 行）仅留 4 项极薄视口 HUD，关闭待修复清单 F22 并通过 448 单测、Clippy 零告警、Debug :15702 与 /publish Release :15710 双实例实机终验
updated_at: "2026-12-22"
---

# 18.4 退场 Egui 16 页工具窗口与极薄视口 HUD 收口

> 状态：**✅ 收官**（2026-12-22）｜ 所属步骤：[步骤 18 README](../README.md)

## 计划

把寄生在工具窗口里的 `MonitorHistory` 0.5 秒采样节拍抽离到独立 Bevy 系统；正式拆除 `ash_overlay/src/tool_window/` 全 16 页、`selection_pill.rs` 与 `egui_input.rs`，将 `ash_overlay` 收口为仅绘右上角坐标盘、光源 2D 徽标、远程虚拟光标与加载提示的极薄非交互视口 HUD；同步刷新架构守卫、阅读路线与待修复清单 `F22`，完成全仓单测、Clippy 及 Debug `:15702` / `/publish` Release `:15710` 双端口实机终验。

## 结果

已全部落地并通过实机验收：

1. **监控采样节拍独立解耦（`18.4.1`）**：
   - 在 `ash_render_core/src/stats/monitor_history.rs` 新增 `MonitorHistory::tick_and_sample`（0.5s 间隔，附单元测试），并在 `ash_renderer/src/driver/mod.rs`（`AshDriverPlugin`）注册 `MonitorHistory` 资源与 `Update` 阶段 `tick_monitor_history` 系统；彻底脱离任何视口 UI 驱动。
   - `CullDiagnostics` 远程 10 秒租约由 `Instant::now()` 自动到期控制，脱离工具窗口 `panel_active`。
2. **彻底删除 16 页工具窗口并收口极薄视口 HUD（`18.4.2`）**：
   - 删除 `ash_overlay/src/tool_window/` 全部 29 个文件、`widgets/selection_pill.rs` 与 `framework/egui_input.rs`；去掉 `F1`/`F2` 热键与 `.temp/tool_window_ui.json` 落盘；`PointerCapture` 恒为空释放态（零拦截 3D 视口鼠标/键盘输入）。
   - `ash_overlay` 规模由 **41 个文件约 8,950 行**缩减至 **9 个文件 1,825 行（净减 ~7,125 行，瘦身 79.6%）**；`ash_overlay/Cargo.toml` 同步移除 `ash_render_features`、`serde_json`、`wgpu-types` 与多余 `bevy_*` 特性。
3. **架构守卫、文档与 `F22` 收口（`18.4.3`）**：
   - 同步更新 `ash_renderer/src/architecture_tests.rs`（收紧 `ash_overlay` 依赖白名单禁止依赖 `ash_render_features`，移除已删除的 `tool_window/params.rs` 条目）。
   - 刷新 `.agents/docs/阅读路线/{编排,绘制,路线}.md` 对 `ash_overlay` 与 `ash_remote`（116 方法）的描述。
   - 在 `.agents/steps/待修复清单/待修复清单.md` 中正式核销关闭 **`F22`**（宿主不再含任何文本输入框，中文输入/剪贴板/光标由外置 Ash Editor 原生承载）。
4. **全量验证与 `/publish` 双实例实机终验**：
   - **9 自研包单元测试 + 全部跨包架构守卫**：**448 / 448 全绿**；`cargo clippy -p ash_overlay -p ash_remote -p ash_renderer --all-targets --no-deps -- -D warnings` **0 警告**。
   - **Debug（`:15702`）实机验证**：116 个自定义 BRP 方法、`58.9 FPS` / GPU `2.18 ms`、`monitor_history` 采样点实测持续增长（`2 → 5`）、`stages=30`、`axis=(True,True)`、`lazy_roots=3`，**0 VUID / 0 SYNC-HAZARD**。
   - **`/publish` Release（`publish/ash_renderer.exe`，`:15710`）实机验证**：116 个自定义 BRP 方法、`58.9 FPS` / GPU `2.05 ms`、`monitor_history` 持续增长（`2 → 5`）、0 报错；加载 `sponza/glTF/Sponza.gltf` 实拍 `PrintWindow` 目视确认 3D 视口干净清爽、零工具窗口遮挡。
