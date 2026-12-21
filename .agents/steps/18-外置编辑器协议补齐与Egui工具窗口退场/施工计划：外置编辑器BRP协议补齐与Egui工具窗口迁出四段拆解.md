# 施工计划：外置编辑器 BRP 协议补齐与 Egui 工具窗口迁出四段拆解

本计划为 `ash_renderer` 补齐全面对接外置 Rust Tauri / AGY 编辑器（独立仓库 `F:\okzkx\agy-scenes`）所需的最后一块 JSON-RPC（BRP）协议拼图，在保留 Egui 作为参照标尺完成 16 页全量实机联调后，把 `ash_overlay` 中约 5,500+ 行的 `tool_window/` 全部安全退场、仅留极薄视口内空间 HUD，让渲染器主窗口彻底清爽无遮挡；本步骤不破坏既有 107 个 BRP 接口兼容、不改动任何渲染画质算法，也不强行在本步彻底重写自研 2D 管线来消灭最后 3 个视口叠加件。

> 状态：**⬜ 已立案待开工（2026-12-21 新增立案，原步骤 18～20 顺延至步骤 19～21）** ｜ 所属步骤：[步骤 18 README](README.md) ｜ 全局入口：[学习目标实现步骤](../学习目标实现步骤.md)
>
> **编号与转正核验**：紧随已收官的步骤 17（`17-SCGI与阴影渲染缺陷专项优化/`），按用户指令在 **步骤 18** 立案「外置编辑器协议补齐与 Egui 工具窗口退场」（`18.1`～`18.4`），同步将原[外置拓展需求](../外置拓展需求/外置拓展需求.md) `#26 外置 WebView 控制台` 升级转正移出，原步骤 18（自然环境与氛围）、19（次世代表面）、20（水面）整体顺延至步骤 19、20、21。

---

## 一、当前源码现状核实（2026-12-21 实查）

逐一核查 `ash_renderer/crates/ash_overlay` 与 `ash_renderer/crates/ash_remote`，精确盘清“已有能力”与“真实缺口”：

1. **`ash_overlay` 规模与两类职责边界清晰（属实）**：
   - 全包 41 个文件约 8,950 行（出处：`ash_renderer/crates/ash_overlay/src/`），已严格零 `ash::vk` 依赖、处于叶节点位置；
   - **可 100% 搬出部分**：`tool_window/` 下全部 16 个页面（出处：`tool_window/nav.rs` 的 `ToolPage`，共约 5,500+ 行：管线总览、光线求交、剔除与 LOD、阴影、着色模式、全局光照 IBL/GI、SSAO、程序化天空盒、直接光方向、颜色校验、SSR、后处理、帧统计、持续监控、相机控制、实体层级树）以及布局持久化 `saved_ui_state.rs`；
   - **视口内空间强耦合部分**：`widgets/` 下的 `axis_gizmo.rs`（右上角跟随相机实时旋转的双盘）、`light_badges.rs`（3D 世界投影 2D 光源图标并写出点选命中区 `LightBadgeHitTarget`）、`virtual_cursor.rs`（最顶层远程虚拟指针）和 `asset_load_popup.rs`（右下角无编辑器时的轻提示加载菊花）；`selection_pill.rs` 仅服务于隐藏工具窗口时跳转回实体树页，随工具窗口退场一并移除。
2. **现役 107 个 BRP 方法已覆盖 ~85% 业务控制面（属实）**：
   - 出处：`ash_renderer/crates/ash_remote/src/lib.rs`（含单元测试 `registers_all_107_custom_brp_methods` 锁定 107 项自定义方法，并明确禁止注册场景清单类接口）；
   - 颜色示波器三域 256-bin 直方图与 CbCr 矢量数据已由 `color_scope_get` 完整输出（出处：`ash_remote/src/features/color_scope.rs`）；
   - 选中实体 GPU 渲染资源三段快照（实例/材质槽、可见性诊断、网格与 LOD、BLAS、贴图驻留与去重显存）已由 `selection_get` 完整输出（出处：`ash_remote/src/edit/selection.rs` 第 46～183 行）。
3. **精准定位 6 处必须补齐的 BRP 与隐藏耦合缺口（属实）**：
   - **缺口① 管线总览数据未暴露**：`FrameTrace`、`FRAME_STAGES` ①～⑪ 静态真源与 `feature_passes` 托管通道清单目前没有任何 `ash_remote` 方法读取；
   - **缺口② 部分设置只有写口、无只读口**：`ash_remote/src/features/render_settings.rs` 中的 `set_render_mode`、`bloom_set`、`smaa_set` 均须带写参数，缺少无副作用一次同步全部渲染设置的 `render_settings_get`；
   - **缺口③ 缺少按页签聚合快照与版本心跳**：若外置编辑器每 250–500ms 分别发十几个 HTTP 请求，会在 `RemoteLast` 主线程制造不必要的往返抖动；需要单次聚合接口 + 轻量版本号（`selection_gen`、`tree_gen`、`scene_gen`、`shader_reload_gen`）；
   - **缺口④ 监控历史曲线只返最新 1 点**：`ash_remote/src/census/monitor.rs` 的 `monitor_stats` 只取 `history.samples.back()`，尚未暴露过去 600 秒时间序列；
   - **缺口⑤ 大场景 `scene_tree` 全量重建与实体详情/缩略图私有在 `ash_overlay`**：`ash_remote/src/edit/scene.rs` 的 `scene_tree` 每次全表重建并递归序列化整棵树（在 16,260 实体 `Zero Day` 上会产生数 MB JSON 与帧耗时尖刺），且材质/光源摘要卡、反射组件行与 `make_thumbnail`（64×64 降采样 + 负缓存）目前仅存在于 `ash_overlay/src/tool_window/entity_tree/`；
   - **缺口⑥ 隐藏生命周期耦合（极易漏踩的坑）**：核查 `ash_overlay/src/tool_window/params.rs` 第 157～168 行与第 244～247 行发现：**`FpsMeter::tick` + `MonitorHistory::sample` + `PerfPanelCache::refresh` 目前挂在 `ToolWindowParams::tick_snapshot` 里驱动，且 `cull_diag.panel_active` 写死依赖工具窗口是否停留在剔除/实体树页！** 若退场 `ToolWindowParams` 时不先把监控节拍抽成独立系统并为 `cull_diag.panel_active` 提供远程门控，删掉工具窗口后 `monitor_stats` 会立刻停跳、剔除诊断也会永久关闭。

---

## 二、四段拆解与验收标准草案

### 18.1 管线追踪与全局只读设置聚合 BRP 接口

本段一次补齐外置编辑器接管「管线总览 + 11 个渲染功能页 + 相机 + 性能监控」所需的全部只读、聚合与门控缺口，为独立编辑器仓步骤 4 与步骤 5.3 铺平通道，同时 100% 保持既有 107 个接口兼容。

- **小步拆解（对应 `step/18.1` 上逐笔提交）**：
  - `18.1.1` **管线追踪与全局只读设置接口**：新增 `ash_renderer/pipeline_trace`（基于 `FRAME_STAGES` 单一真源输出 ①～⑪ 阶段结构、分层标签、本帧 `FrameTrace` 录制态/原因/GPU 毫秒、可写开关绑定名与 `feature_passes` 托管通道清单）与 `ash_renderer/render_settings_get`（无副作用一次返回 `RenderMode`、`BloomSettings`、`SmaaSettings` 及全部特性 `*Settings` 当前值与范围常量元信息，供外置编辑器首帧同步全部控件）。
  - `18.1.2` **按需聚合快照与 600 秒监控历史接口**：新增 `ash_renderer/editor_snapshot`（接收 `sections: ["pipeline" | "perf" | "monitor" | "streaming" | "selection" | "camera" | "sun" | "exposure" | "shader_reload" | ...]`，单次请求只打包当前激活页签所需区块，并始终附带轻量 `versions` 对象供 100–200ms 心跳秒感知选区/实体树/场景/着色器变化）；新增 `ash_renderer/monitor_history`（按 `since_elapsed` 或 `span_secs` 增量/窗口返回 `MonitorHistory` 时间序列）。
  - `18.1.3` **诊断门控、全方向光与坐标盘开关补齐**：为 `cull_diag.panel_active` 补齐远程门控参数（如在 `cull_set_enabled` 或独立 `diag_gate_set` 中提供带超时自动复位的远程激活开关，防止编辑器异常断开后永久白跑 GPU 回读）；给 `sun_set` 补齐可选 `all_lights: bool`（默认 `false` 兼容旧单灯语义）；若需远程控制视口内右上角坐标盘显隐，补齐轻量 `axis_gizmo_get` / `axis_gizmo_set`（或下沉 `AxisGizmoSettings` 至 `ash_scene` 供 `ash_remote` 与视口 HUD 共享）；更新 `ash_remote` 方法数单测守卫。
- **独立验收（判定线草案）**：
  - 全仓 11 自研包单测、跨包架构守卫、严苛 Clippy 与更新后的 BRP 方法清单守卫全绿；
  - 既有 107 个 BRP 方法签名与返回字段零破坏（现役回归脚本全过）；
  - 实机对比 `pipeline_trace` / `render_settings_get` / `monitor_history` 与现役 Egui 面板读数逐字段 1:1 吻合，`RemoteLast` 聚合轮询对稳态帧耗时影响可忽略（实测记录增量毫秒）。
- **明确不碰什么**：本段不碰实体层级树与缩略图（归 `18.2`），不删任何 Egui 工具窗口代码（归 `18.4`），不改渲染画质算法。

---

### 18.2 大场景增量实体树、属性检视与按需贴图缩略图接口

本段专门攻克万级实体场景的远程检视性能问题，把原私有在 `ash_overlay` 里的增量树索引、实体详情组装和 64×64 缩略图降采样下沉成纯数据公共设施，让 `Zero Day`（16,260 实体）在外置编辑器里依然流畅秒搜。

- **小步拆解**：
  - `18.2.1` **下沉增量层级树缓存并升级 `scene_tree`**：将原 `ash_overlay/src/tool_window/entity_tree/tree_state.rs` 的增量索引缓存与脏观察器下沉至 `ash_scene`（零 `egui`、零 `ash::vk`），维护单调递增 `tree_gen`；升级 `ash_renderer/scene_tree`——**无参调用严格保留旧版全树返回语义保兼容**，传入参数时支持：`if_none_match_gen`（未变直接秒返 `unchanged: true`）、`parent`（按父实体单层懒展开）、`query` + `filter`（服务端名称/`#编号`/分类过滤）、`offset`/`limit` 分页以及 `ancestors_of`（供 3D 视口点选后一键拉取祖先路径自动展开树）。
  - `18.2.2` **下沉实体属性快照并新增 `entity_details`**：将 `details.rs` 中的纯数据采集逻辑（材质摘要卡、方向光/点光/聚光/局部灯槽摘要卡、本地 YXZ 欧拉与世界 Transform、子树可绘计数、贴图槽位清单与已注册 Bevy Reflect 组件只读字段）下沉至 `ash_scene` / `ash_remote`，新增 `ash_renderer/entity_details`（支持按 `entity` 或 `light_slot` 查询，合并既有 `gpu_resources` 一次返回）。
  - `18.2.3` **按需 64×64 贴图缩略图接口 `texture_thumbnail`**：将 `thumbnails.rs` 的 `make_thumbnail`（4×4 块均值降采样至最长边 64px）与 `Some(None)` BCn 负缓存下沉为与 `egui` 解耦的纯数据缓存，新增 `ash_renderer/texture_thumbnail`——接收贴图 `asset_id`，按需编码为轻量 PNG Base64 返回（仅约 3–6 KB），无 CPU 原始像素的 BCn/浮点图快速返回结构化不可预览标记，绝不重复解码。
- **独立验收（判定线草案）**：
  - 在 16,260 实体 `Zero Day` 实测：懒展开单层、关键词搜索与 `if_none_match_gen` 命中耗时均显著优于原全量 `scene_tree`，`RemoteLast` 无明显卡顿尖刺；
  - 三场景抽测普通实体、父节点子树、各类光源与压缩/未压缩贴图，`entity_details` 与 `texture_thumbnail` 数据与原 Egui 属性区 1:1 一致；
  - 原无参 `ash_renderer/scene_tree` 与 `selection_get` 保持 100% 兼容，跨包依赖继续守住 `ash_scene` / `ash_remote` 零 `ash::vk`、零 `egui` 红线。
- **明确不碰什么**：不实现实体写盘持久化或 3D 变换手柄；不删原 Egui 实体树页（留待 `18.3` 对照、`18.4` 退场）。

---

### 18.3 外置编辑器双轨 1:1 对照联调与协议收口

本段在保留窗口内 Egui 的安全窗口期，把独立仓库 `F:\okzkx\agy-scenes` 升级完成的 Rust Tauri 桌面编辑器与 AGY 全局插件接上真实 `ash_renderer` 做全量双轨对账，确认每一页都能完全替代 Egui 后再动刀清理。

- **小步拆解**：
  - `18.3.1` **全 16 页 + 场景管理双端口实机 1:1 对照**：分别连接 Debug（`:15702`）与 Publish Release（`:15710`）实例，在 Sponza、Zero Day、Emerald Square Day 三场景下，逐项比对原 Egui 全部 16 页与外置编辑器的读数精度、开关联动（含 GI 自动开 IBL、着色器热重载报错、剔除门控自动开关）、高频滑杆拖拽流畅度、8Hz 颜色示波器、万级实体树搜索/3D 点选联动、Transform 旋转与 600 秒监控曲线。
  - `18.3.2` **联调缺陷修复与协议回归固化**：集中收口联调中发现的任何参数范围夹紧分歧、JSON 字段精度/空值边界、端口切换/热切时序竞态，并在 `ash_remote` 补齐对应单元/集成回归测试，出具《16 页功能迁移核销对照表》。
- **独立验收（判定线草案）**：
  - 16 个原 Egui 工具页全部完成实机 1:1 核销（每项均可在外置桌面端与 AGY 全局插件端独立完成、无功能缺口）；
  - 三场景热切、高频拖拽与长时轮询下 Vulkan 验证层 + 同步验证 0 报错、帧率基线无明显回退。
- **明确不碰什么**：本段不删除 `tool_window/` 代码，确保发现任何缺口时随时可开原 Egui 比对。

---

### 18.4 退场 Egui 16 页工具窗口与极薄视口 HUD 收口

确认外置编辑器已 100% 接管全部工具窗口能力后，本段安全拆除渲染器内全部重型工具窗口代码，把监控节拍底座彻底解耦出来，并将 `ash_overlay` 收口为极薄视口内空间 HUD。

- **小步拆解**：
  - `18.4.1` **抽离监控节拍与资源归属解耦**：将原寄生在 `ToolWindowParams::tick_snapshot` 中的 `FpsMeter`、`MonitorHistory` 采样与分位统计推进迁至独立轻量 Bevy 系统（`ash_render_core` 或 `driver` 观测系统），确保彻底移除工具窗口后 `monitor_stats` / `monitor_history` / `perf_stats` 在所有帧照常准确更新；把不再需要的 Egui 专用 UI 资源与采集系统（如 `SelectedDetails`、`TexturePreviewHandles`、`TransformDragCache`、`.temp/tool_window_ui.json` 读写）一并剥离。
  - `18.4.2` **删除 `tool_window/` 全 16 页并收口极薄视口 HUD**：删除 `ash_overlay/src/tool_window/` 全部 16 页及 `chrome.rs`/`nav.rs`/`params.rs`/`saved_ui_state.rs`/`window_state.rs` 与 `widgets/selection_pill.rs`，去掉 `F1`/`F2` 工具窗口热键；将 `ash_overlay` 精简为仅承载视口内空间强耦合 HUD 的极薄层——`axis_gizmo`（右上角坐标盘）、`light_badges`（3D 光源 2D 徽标与点选命中区）、`virtual_cursor`（远程虚拟光标）与极简 `asset_load_popup`（无编辑器时右下角加载提示），并核对键盘/鼠标输入拦截逻辑大幅简化（无工具窗口可抢焦点，待修复清单 `F22` 中文输入法问题如实评估关闭或注明已不再适用）。
  - `18.4.3` **架构守卫、文档刷新与全仓/正式版总终验**：同步更新跨包架构守卫测试、全套 `.agents/docs/阅读路线/` 中关于 `ash_overlay` 的描述、`/publish` 正式版构建，并在三场景完成无工具窗口下的 Release GPU/CPU 基线对比、Debug 0 VUID / 0 SYNC 与外置编辑器联合终验。
- **独立验收（判定线草案）**：
  - `ash_overlay/src/tool_window/` 彻底清零，启动 `ash_renderer` 后 3D 视口干净无遮挡，右上角坐标盘、光源徽标、虚拟光标与加载提示正常工作；
  - 无工具窗口时外置编辑器全功能（含 `monitor_stats` / `monitor_history` / `pipeline_trace` / `scene_tree` / `color_scope_get`）100% 正常响应；
  - 全仓自研包单测、跨包架构守卫、严格 Clippy 零告警、三场景 Debug 0 VUID 与 `/publish` Release 实跑对比验收全绿，如实记录代码行数缩减与 CPU/二进制收益。
- **明确不碰什么**：不强行在本段移除 `egui` 底层依赖去自写 2D 矢量/文字渲染管线（留作后续可选评估项，不把渲染器主线拖进自研 2D GUI 泥潭）。

---

## 三、施工前待拍板清单

| 编号 | 归属段 | 待拍板点 | 默认倾向（开工前确认） |
|---|---|---|---|
| D1 | `18.1` | `cull_diag.panel_active` 远程门控防泄漏策略：采用带心跳租约（如 10 秒未续租自动关闭 GPU 回读）还是纯显式开关？ | 强烈推荐 **10 秒租约（lease）**，外置编辑器停留剔除/检查器页期间随心跳自动续租，意外崩溃或关窗后渲染器 10 秒内自动停掉 GPU 回读零永久开销 |
| D2 | `18.4` | 退场 16 页工具窗口后，`ash_overlay` 保留的 4 个极薄视口 HUD（坐标盘、光源徽标、虚拟光标、加载提示）是否足够，还是需要额外立后续段彻底移除 `egui` 依赖？ | 默认先在 `18.4` 收口为极薄视口 HUD（零风险、立减 ~5,500+ 行）；彻底去 `egui` 依赖如后续仍有诉求可另记外置拓展评估 |
| D3 | `18.4` | `待修复清单` 中原 `F22`（egui 输入框不支持中文 IME）在工具窗口全部退场后的处置口径 | 工具窗口全部退场后 `ash_renderer` 窗口内已无任何文本输入框，可在 `18.4` 收官时以“宿主不再含输入框，文本输入全面交由外置编辑器”关闭归档 |
