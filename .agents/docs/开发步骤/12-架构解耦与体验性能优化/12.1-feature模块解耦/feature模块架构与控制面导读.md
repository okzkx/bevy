# feature 模块架构与控制面导读

> 面向下一个读 `ash_renderer` 代码的人：说明 12.1 解耦收口后，一个渲染 feature 如何从启动初始化、窗口 resize、每帧备料与追踪、到 BRP/UI 控制面走完全链路。验收细节归 [12.1.6-判定线核销](12.1.6-判定线核销.md)，本文只讲架构与阅读路径。

## 一、全景：为什么这样分，一眼去哪看

`ash_renderer` 采用**静态强类型 + 功能自治门面**组织全部 13 个渲染功能模块（不引入 `Box<dyn RenderFeature>` 动态分发或动态 RenderGraph，`record_frame.rs` 保持九段显式 Vulkan 录制序与显式布局屏障）：

```text
  overlay/tool_window/*       remote/features/* (薄协议壳: serde + JSON)
            │                             │
            └──────────┬──────────────────┘
                       ▼  (仅经 render 门面: *Settings / *_port / 只读诊断)
  driver/ (帧编排: vulkan_lifecycle / resize / draw_frame / prepare/*)
                       │  (经 <Feature>Stage → <Feature>Gpu / Prepared<D>)
                       ▼
  render/passes/<feature>/
    ├── mod.rs                 阅读名片（九段位置/输入输出/关档策略/文件表）+ 门面重出口
    ├── <feature>_gpu.rs       <Feature>Stage（阶段 A 建目标交 layout）→ <Feature>Gpu（阶段 B 成品）
    ├── <feature>_port.rs      对外窄控制面（参数校验 + GPU 读回解码 + 快照返回，错误走 PortError）
    └── <targets/pipelines/*>  Vulkan 私有实现细节（不暴露给 remote/）
```

**阅读任意一个 feature 时的三跳路径**：

1. 打开 `render/passes/<feature>/mod.rs`：顶部名片直接交代九段位置、输入/输出、关档等价策略和目录内每个文件的职责。
2. 打开 `<feature>_gpu.rs`：看它怎么初始化（Stage A / Stage B）、怎么 `resize`、怎么在 `on_submitted` 发布帧状态，以及字段声明顺序如何自动保证 `Drop` 拆除顺序（管线先于目标）。
3. 打开 `<feature>_port.rs`（控制与取证）和 `driver/render_loop/prepare/<feature>.rs`（帧内备料与 `Prepared<D>` 自报追踪）。

## 二、新增与核心文件分工表

| 层级 | 文件 | 一句话职责 |
|---|---|---|
| 错误与回读底座 | `render/core/port_error.rs` | 定义 `PortError`（`InvalidParams` / `Internal` / `ComponentError`）及 `render` 内部共用的资源取用与缓冲字节回读助手 |
| 统一设置注册 | `render/frame/feature_settings.rs` | `register_feature_settings(app)` 单一入口注册全部渲染 `*Settings` 与只读 `*Diagnostics` 资源 |
| 自报追踪骨架 | `render/stats/frame_trace.rs` | `SegmentOutcome`（含 `RecordedNote`）与 `Prepared<D>`，供备料单元返回录制束的同时自报本段追踪状态，`FrameTrace::apply` 统一落账 |
| 协议错误映射 | `remote/common/params.rs` | `port_err(PortError) -> BrpError` 统一映射渲染层控制面错误回 BRP 协议错误码 |
| 自治运行时包（10 个） | `passes/{visibility,gbuffer,shadow,lighting,transparent,ssao,reflection,gi,ray_tracing,post}/*_gpu.rs` | 将各 feature 原本平铺在 `init_chain!` 的 Targets + Pipelines + 局部状态收成单资源 `<Feature>Gpu`，并提供两阶段构造 `<Feature>Stage` 与幂等 `resize` |
| 窄控制面（10 个） | `passes/{visibility,shadow,lighting,sky,ibl,ssao,reflection,gi,ray_tracing,post}/*_port.rs` + `ssao_settings.rs` | 收口全部 GPU 缓冲/图像读回、位域/偏移解码、抽样统计与参数校验；`ssao_settings.rs` 同时作为 UI 与 BRP 的范围单一真源 |

## 三、逐时刻流程走读

### 1. 启动阶段（Startup）

1. `AshDriverPlugin::build` 调用 `render::register_feature_settings(app)`，一次性注册全部 feature 的 `*Settings` 与只读诊断资源（即使禁渲染宿主也能安全读写设置）。
2. `vulkan_lifecycle::try_init_vulkan` 执行两阶段装配：
   - **阶段 A**：各功能构造 `<Feature>Stage::new(...)`，建立尺寸相关目标与描述符集布局，把 `SetLayout` 列表登记进 `SetLayouts`。
   - **阶段 B**：各功能调用 `stage.finish(&ctx, &set_layouts)` 构造全部图形/计算管线，返回单一自治资源 `<Feature>Gpu`（光线求交不支持时 `Option<RayTracingGpu>` 为 `None`）。
3. `InitChain` 将全部 23 项资源插入 `World`；退出时 `teardown_vulkan` 在 `device_wait_idle` 后按表序移除，每个 `<Feature>Gpu` 内部靠 Rust 字段声明顺序保证先拆管线再拆目标与内存。

### 2. 窗口 resize 阶段

`draw_frame` 帧首检测 `ResizeGate`（最小化时整帧让路不碰 Vulkan；非零新尺寸走 `rebuild_size_dependent`）：

1. 先幂等重建 `Swapchain` 与 `FramePool` 深度附件。
2. 随后顺序调用各功能自治包的幂等 `resize`：`ray_tracing.resize` → `visibility.resize`（重建 Hi-Z 并重置 warmup）→ `post.gpu.resize`（Bloom/SMAA）→ `post.gbuffer.resize`（重绑新深度视图）→ `cluster.gpu.resize` → `ssao.resize` → `reflection.resize`（GI SCGI 1/4 目标在帧内 `ensure_scgi` 按需懒重建）。

### 3. 单帧主循环（`Last`：`draw_frame`）

1. **等帧槽 & acquire**：`wait_for_slot` 取得本帧槽 `slot`，`acquire_index` 拿到呈现目标（`OUT_OF_DATE` 标过时并让路，保留上一帧 `FrameTrace` 读数）。
2. **账本装配 & UBO/环写入**：增量组装 `DrawList`、写阴影/后链/分簇/GI/主帧 UBO 与四条实例环。
3. **备料与自报追踪**：调用各功能 `prepare` 单元，每个单元按自身门控返回 `Prepared<D> { draw, outcome }`（或录制束 + `SegmentOutcome`）。
4. **九段静态录制与提交**：组装 `RenderFeatures` 与 `SceneResources`，调用 `gpu.frames.record_frame(&target, &mut feature, &res)` 完成静态九段录制与 `vkQueueSubmit`。
5. **提交后状态发布**：仅在 `record_frame` 提交成功后，顺序调用 `gi.gpu.on_submitted(...)`、`ssao.gpu.on_submitted(...)`、`reflection.gpu.on_submitted(...)`、`visibility.on_submitted()`，确保失败或让路帧绝不污染回读新鲜度与 Hi-Z warmup 账本。
6. **追踪落账 & 推进**：7 个结构段记 `Recorded`，其余 23 个功能与子行直接 `frame_trace.apply(id, outcome)` 落账，填独立 GPU 毫秒后 `advance()` 推进帧槽。

### 4. BRP 远程控制与读数（`RemoteLast`）

1. 外部 JSON-RPC 请求命中 `remote/features/<feature>.rs` 的薄协议壳。
2. **写路径**：`parse_params` 反序列化 serde 结构体 → 调用 `render::apply_<feature>_settings` 校验并写入 `*Settings` → `PortError` 经 `port_err` 映为 `BrpError` → 返回回读 JSON。
3. **纯 GPU 读路径**（如 `gi_stats` / `ssao_stats` / `ssr_stats` / `ibl_census` / `color_scope_get`）：协议壳直接调用 `render::read_*`，由 `*_port.rs` 完成 fence 保护/一次性 staging 回读与字节解码。
4. **跨 `scene` 对照读路径**（如 `shadow_stats` / `cull_stats` / `occlusion_probe` / `lod_census` / `transparent_sort_check`）：为严守 `render/` 不反向依赖 `scene/`，协议壳先从 `scene::InstanceLedger` + `MeshPool` 收集纯几何参照切片传入 `render` 控制面，控制面只做 GPU 读回与数学对照并返回纯结构体，协议壳拼装最终 JSON。

## 四、失败路径与稳态路径

- **禁渲染宿主 / 设备无光追**：`register_feature_settings` 仍正常注册设置资源；`RayTracingGpu` 缺席时 `draw_frame` 整段跳过并自报 `NotReady`，BRP 查光追读数返回 `PortError::Internal`（与改前一致）。
- **提交前让路（最小化 / `OUT_OF_DATE`）**：`gi.gpu.invalidate_frame_submission()` 已在帧首清空本帧提交资格，让路帧不触碰 `on_submitted`，`FrameTrace` 保持上一有效帧快照。
- **静态收敛冻结稳态**：`gi_local` 门控进入冻结后，`prepare_gi` 返回 `Prepared::skipped(...)` 不录 GI 计算链，`draw_frame` 继续允许合成消费持久辐照度图，`FrameTrace` 记为 `AutoSkipped` 而非 `Unknown`（由 `draw_frame::tests` 4 条单测永久看护）。

## 五、代码改动简要解析（`git diff --stat bad8a5a82..HEAD -- ash_renderer/`）

全段共修改 **94 个代码文件**（`+7,136 / -5,572` 行），零 WGSL、零 `Cargo.toml` 改动：

- **新增文件（23 个，全部遵循完整主角名词命名）**：
  - 公共骨架（2 个）：`render/core/port_error.rs`（134 行）、`render/frame/feature_settings.rs`（55 行）。
  - 运行时自治包（10 个）：`gbuffer_gpu.rs`（85）、`gi_gpu.rs`（155）、`lighting_gpu.rs`（88）、`post_gpu.rs`（177）、`ray_tracing_gpu.rs`（94）、`reflection_gpu.rs`（99）、`shadow_gpu.rs`（70）、`ssao_gpu.rs`（150）、`transparent_gpu.rs`（125）、`visibility_gpu.rs`（99）。
  - 窄控制面与设置真源（11 个）：`gi_port.rs`（1,449）、`ibl_port.rs`（371）、`cluster_port.rs`（225）、`color_scope_port.rs`（180）、`ray_tracing_port.rs`（317）、`reflection_port.rs`（317）、`shadow_port.rs`（186）、`sky_port.rs`（298）、`ssao_port.rs`（298）、`ssao_settings.rs`（163）、`visibility_port.rs`（382）。
- **重点瘦身与扩展文件**：
  - `remote/features/*.rs`（13 个文件大幅瘦身，总计净减 **3,405 行**，其中 `gi.rs` 1,457 → 83 行、`ssao.rs` 420 → 111 行、`ibl.rs` 375 → 28 行、`ssr.rs` 326 → 22 行）。
  - `driver/render_loop/draw_frame.rs`（1,049 → 737 行，清空 49 处硬编码 `mark_reason`）、`driver/vulkan_lifecycle.rs`（`init_chain!` 54 → 23 项）、`driver/resize.rs`（统一调各自治包 `resize`）、`driver/render_loop/prepare/*.rs`（全部迁到 `*Gpu` 与 `Prepared<D>`）。
  - `render/mod.rs`（435 → 341 个符号，按层与功能门面分区）与全部 13 个 `render/passes/*/mod.rs`（统一阅读名片）。
  - `overlay/tool_window/{mod,ssao}.rs`、`driver/upload/*.rs`、`remote/census/frame_dump.rs`（适配 `PostGpu` / `RayTracingGpu` / `SSAO_UI_*_RANGE`）。
