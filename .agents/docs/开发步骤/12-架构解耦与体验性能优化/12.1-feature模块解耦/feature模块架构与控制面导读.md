# feature 模块架构与控制面导读

这篇导读梳理步骤 12.1 完成渲染功能模块解耦后的整体架构：一个渲染功能从启动初始化、窗口尺寸变化、每帧准备与执行追踪，到外部 BRP 远程接口和 egui 面板控制，是如何各司其职走完全程的。具体验收证据见 [12.1.6-判定线核销.md](12.1.6-判定线核销.md)。

**核心判断：`ash_renderer` 不采用运行时动态多态（`Box<dyn RenderFeature>`）或黑盒式动态 RenderGraph，而是坚持「静态强类型 + 功能自治封装」——每个渲染功能把自己的显存资源、管线、重建逻辑和对外读写接口收进独立目录，主循环只保留清晰的九段显式 Vulkan 录制顺序，远程接口退回纯 JSON 协议壳。**

> **演进提示**：12.1 率先把 10 个核心渲染功能封装成自治包 `<Feature>Gpu`，并大幅瘦身了主循环与远程协议层。此后在 12.3、12.4 和步骤 13 中，项目沿着同一套设计继续推进：一方面补齐了 **`IblGpu`**（`render/passes/ibl/ibl_gpu.rs`）和 **`OverlayGpu`**（`render/passes/overlay/overlay_gpu.rs`），形成了现行完整的 **13 个功能域**（12 个 `*Gpu` 自治包 + 轻量的 `sky`）与 **93 个 BRP 接口**；另一方面把各功能目录进一步统一成了 `config/` + `resources/` + `passes/` + `port/` 四层子目录。下文的架构图与文件表均已核对现行代码路径。

## 一、为什么要这样分层，看一个功能怎么三步上手

在 12.1 之前，渲染器的状态分散在三个地方：启动初始化文件 `vulkan_lifecycle.rs` 平铺了 54 项零散资源；主循环 `draw_frame.rs` 硬编码了 49 处追踪原因；而 `remote/features/` 下的远程接口文件直接操作底层 Vulkan 缓冲做字节回读和解码（光是 `gi.rs` 就膨胀到了 1,457 行）。

解耦之后，整个渲染器的依赖方向变成清晰的单向四层结构：

![渲染功能域标准四层结构与同源控制面](../_assets/feature-4layer-architecture.png)

```text
  overlay/tool_window/*（UI 面板）      remote/features/*（纯 JSON 协议壳：serde 编解码）
              │                                    │
              └─────────────────┬──────────────────┘
                                ▼  只通过 render 门面访问（*Settings / port 接口 / 只读快照）
  driver/（帧编排：vulkan_lifecycle / resize / draw_frame / prepare/*）
                                │  通过 <Feature>Stage → <Feature>Gpu 与 Prepared<D> 交互
                                ▼
  render/passes/<feature>/
    ├── mod.rs           顶部速览卡片（九段位置、输入输出、关闭策略、目录文件表）+ 门面重出口
    ├── <feature>_gpu.rs <Feature>Stage（阶段 A 建目标交布局）→ <Feature>Gpu（阶段 B 建管线成品）
    ├── config/          配置结构体、合法参数范围常量（UI 与 BRP 共用唯一真源）、画质档位
    ├── resources/       显存目标、缓冲环、UBO 打包、管线集合（Vulkan 私有实现细节）
    ├── passes/          每帧调度、录制束与 pass 录制逻辑
    └── port/            对外控制与读数接口（参数校验 + GPU 读回解码 + 快照返回，错误走 PortError）
```

> 注：轻量模块按需裁剪子目录，例如 `gbuffer/` 和 `overlay/` 只保留 `passes/` 与 `resources/`，`sky/` 没有独立 GPU 管线，仅保留 `config/settings.rs` 与 `port.rs`。

今后要读任意一个渲染功能的代码，按**三跳路径**最快摸清全貌：

1. **先打开 `render/passes/<feature>/mod.rs`**：文件顶部说明直接写清它在九段录制里的位置、吃什么贴图、吐什么结果、关闭后怎么等价回退，以及目录里每个文件的分工。
2. **再打开 `<feature>_gpu.rs`**：看它怎么两阶段初始化（`Stage` → `Gpu`）、怎么响应窗口 `resize`、提交成功后在 `on_submitted` 发布什么状态，以及结构体字段顺序如何自动保证退出时先拆管线再拆目标显存。
3. **最后看 `port/` 和 `driver/render_loop/prepare/<feature>.rs`**：前者看外部怎么改参数、读统计；后者看每帧如何准备数据并通过 `Prepared<D>` 自报执行状态。

## 二、公共骨架与核心文件分工

| 层级 | 现行文件路径 | 一句话职责 |
| --- | --- | --- |
| 错误与回读底座 | `render/core/port_error.rs` | 定义控制面统一错误 `PortError`（`InvalidParams` / `Internal` / `ComponentError`）及 `render` 内部共用的资源获取与缓冲字节回读工具 |
| 统一设置注册 | `render/frame/feature_settings.rs` | `register_feature_settings(app)` 单一入口注册全部渲染功能的 `*Settings` 与只读 `*Diagnostics` 资源 |
| 自报追踪骨架 | `render/stats/frame_trace.rs` | 定义 `SegmentOutcome`（含 `RecordedNote`）与 `Prepared<D>`（把录制数据和追踪状态打包一起返回），再由 `FrameTrace::apply` 统一写入追踪表 |
| 协议错误映射 | `remote/common/params.rs` | `port_err(PortError) -> BrpError` 把渲染层的控制面错误统一映射成 BRP（Bevy Remote Protocol 远程调试协议）错误码 |
| 自治运行时包（现行 12 个） | `passes/{visibility,gbuffer,shadow,lighting,transparent,ssao,reflection,gi,ray_tracing,post,ibl,overlay}/*_gpu.rs` | 把各功能原本平铺在启动链里的 Targets、Pipelines 和运行状态收成单一资源 `<Feature>Gpu`，提供两阶段构造 `<Feature>Stage` 与幂等 `resize`（12.1 落地前 10 个，步骤 13 补齐 `ibl_gpu.rs` 与 `overlay_gpu.rs`） |
| 外部控制与读数接口 | `passes/{visibility,shadow,lighting,ibl,ssao,reflection,gi,ray_tracing,post,transparent}/port/*.rs` 与 `passes/sky/port.rs` | 收拢所有 GPU 缓冲/贴图回读、字节解码、抽样统计和参数合法性校验，并与 `config/` 共享 UI 和 BRP 的参数范围真源 |

## 三、按生命周期走一遍完整流程

### 1. 启动阶段（Startup）

1. **先注册设置资源**：`AshDriverPlugin::build` 调用 `render::register_feature_settings(app)`，一次性注册全部功能的 `*Settings` 和只读诊断资源。这样即使在禁用渲染器的无头测试环境里，配置读写也能正常工作。
2. **两阶段初始化 Vulkan 资源**：`vulkan_lifecycle::try_init_vulkan` 把建资源和建管线拆成两步，解决跨功能互相引用描述符集布局（`SetLayout`）的鸡生蛋问题：
   - **阶段 A**：每个功能构造 `<Feature>Stage::new(...)`，先建好和窗口尺寸相关的目标贴图与描述符集布局，把自己的 `SetLayout` 注册进全局 `SetLayouts`。
   - **阶段 B**：全部布局登记齐之后，每个功能调用 `stage.finish(&ctx, &set_layouts)` 构造所有图形和计算管线，返回成品自治资源 `<Feature>Gpu`（如果显卡不支持硬件光追，`Option<RayTracingGpu>` 保持为 `None`）。
3. **统一入表与有序拆除**：`InitChain` 把收拢后的核心资源一次性插入 Bevy `World`；程序退出时，`teardown_vulkan` 先等显卡空闲（`device_wait_idle`），再按表顺序移除资源。每个 `<Feature>Gpu` 内部依靠 Rust 结构体字段的声明顺序，自动确保先销毁管线、再销毁贴图目标和显存。

### 2. 窗口尺寸变化阶段（Resize）

每帧开始时，`draw_frame` 先检查 `ResizeGate`。如果窗口被最小化，整帧直接跳过、不碰 Vulkan；如果检测到非零新尺寸，就调用 `rebuild_size_dependent` 按依赖顺序执行幂等重建：

1. 先重建交换链（`Swapchain`）和主深度附件（`FramePool`）。
2. 再依次调用各功能自治包的 `resize`：`ray_tracing.resize` → `visibility.resize`（重建 Hi-Z 深度金字塔并重置预热计数）→ `post.gpu.resize`（重建 Bloom 与 SMAA 目标）→ `post.gbuffer.resize`（重绑新的深度视图）→ `cluster.gpu.resize` → `ssao.resize` → `reflection.resize`（GI 的 1/4 屏幕目标则在帧内 `ensure_scgi` 按需懒重建）。

### 3. 单帧主循环（`Last` 阶段：`draw_frame`）

1. **等帧槽并获取画布**：调用 `wait_for_slot` 等待当前并发帧槽空闲，再调用 `acquire_index` 获取本帧呈现画布。如果交换链返回 `OUT_OF_DATE`（画布过期），立即标记需要重建并跳过本帧，同时保留上一有效帧的 `FrameTrace` 读数。
2. **增量组装场景与写入常量**：组装本帧的 `DrawList`，写入阴影、后处理、光源分簇、GI 和主帧 UBO 以及四条实例缓冲环。
3. **各功能备料并自报追踪状态**：逐个调用 `driver/render_loop/prepare/` 下的备料函数。每个备料函数根据自身开关和场景条件，返回 `Prepared<D> { draw, outcome }`，既交给主循环录制数据，又顺手汇报这一段是已录制、关闭还是自动跳过。
4. **九段静态录制与提交**：把备好的数据装进 `RenderFeatures` 和 `SceneResources`，调用 `gpu.frames.record_frame(&target, &mut feature, &res)` 完成显式九段命令录制并执行 `vkQueueSubmit`。
5. **仅在提交成功后发布帧状态**：只有 `record_frame` 确认提交成功，才依次调用 `gi.gpu.on_submitted(...)`、`ssao.gpu.on_submitted(...)`、`reflection.gpu.on_submitted(...)` 和 `visibility.on_submitted()`。这样即便发生提交失败或中途跳过，也不会污染回读新鲜度和 Hi-Z 预热计数。
6. **写入追踪表并推进帧槽**：7 个固定结构段记为 `Recorded`，其余 23 个功能与子行直接通过 `frame_trace.apply(id, outcome)` 落进追踪表，回填独立 GPU 耗时后调用 `advance()` 切到下一帧槽。

### 4. BRP 远程控制与查询（`RemoteLast` 阶段）

1. 外部发来的 JSON-RPC 请求首先进入 `remote/features/<feature>.rs` 这层薄协议壳。
2. **修改参数（写路径）**：协议壳用 `parse_params` 反序列化 JSON，调用 `render` 导出的 `apply_<feature>_settings` 做范围校验并写入 `*Settings`；若参数非法，把 `PortError` 通过 `port_err` 转成 `BrpError` 返回；成功则返回更新后的 JSON。
3. **纯 GPU 状态查询（纯读路径）**：像 `gi_stats`、`ssao_stats`、`ssr_stats`、`ibl_census`、`color_scope_get` 这类接口，协议壳直接调用 `render::read_*`，由对应功能 `port/` 内部完成栅栏保护、一次性中转回读和字节解码。
4. **需要对照场景几何的查询（跨模块读路径）**：像 `shadow_stats`、`cull_stats`、`occlusion_probe`、`lod_census`、`transparent_sort_check` 既要读 GPU 结果、又要和 CPU 场景几何对照。为了严格守住「`render/` 绝不反向依赖 `scene/`」的架构红线，协议壳先从 `scene::InstanceLedger` 和 `MeshPool` 提取出纯几何数据切片，再作为参数传给 `render` 的 `port/` 接口；控制面只做 GPU 回读和纯数学核对并返回纯结构体，最后由协议壳拼成 JSON 返回。

## 四、异常回退与稳态保障

- **无渲染宿主或显卡不支持光追**：`register_feature_settings` 照常注册全部设置资源。当 `RayTracingGpu` 缺席时，`draw_frame` 自动跳过光追段并自报 `NotReady`，BRP 查询光追数据时返回 `PortError::Internal`，行为与改造前保持一致。
- **提交前跳过帧（窗口最小化或 `OUT_OF_DATE`）**：帧首已通过 `gi.gpu.invalidate_frame_submission()` 清空本帧提交标记，跳过帧绝不调用 `on_submitted`，`FrameTrace` 继续保留上一有效帧的快照。
- **GI 静态收敛冻结稳态**：进入冻结态后，`prepare_gi` 返回 `Prepared::skipped(...)` 不录 GI 计算链，`draw_frame` 继续让合成阶段读取持久化辐照度贴图，`FrameTrace` 准确记为 `AutoSkipped` 而非 `Unknown`（由 `draw_frame::tests` 里的 4 条单元测试长期看护）。

## 五、12.1 当次代码改动汇总

根据当时分支统计（`git diff --stat bad8a5a82..HEAD -- ash_renderer/`），12.1 全段共改动 **94 个 Rust 代码文件（+7,136 / −5,572 行）**，没有改动任何 WGSL 着色器或 `Cargo.toml` 依赖：

- **当年新增 23 个文件**（后续 12.3、12.4 和步骤 13 中，下述 11 个 `*_port.rs` / `ssao_settings.rs` 已进一步拆分整理进各功能的 `port/` 与 `config/` 子目录）：
  - **公共骨架（2 个）**：`render/core/port_error.rs`（134 行）、`render/frame/feature_settings.rs`（55 行）。
  - **首批 10 个运行时自治包**：`gbuffer_gpu.rs`（85 行）、`gi_gpu.rs`（155 行）、`lighting_gpu.rs`（88 行）、`post_gpu.rs`（177 行）、`ray_tracing_gpu.rs`（94 行）、`reflection_gpu.rs`（99 行）、`shadow_gpu.rs`（70 行）、`ssao_gpu.rs`（150 行）、`transparent_gpu.rs`（125 行）、`visibility_gpu.rs`（99 行）。
  - **首批 11 个控制面与设置真源文件**：`gi_port.rs`（1,449 行）、`ibl_port.rs`（371 行）、`cluster_port.rs`（225 行）、`color_scope_port.rs`（180 行）、`ray_tracing_port.rs`（317 行）、`reflection_port.rs`（317 行）、`shadow_port.rs`（186 行）、`sky_port.rs`（298 行）、`ssao_port.rs`（298 行）、`ssao_settings.rs`（163 行）、`visibility_port.rs`（382 行）。
- **重点瘦身与重构的文件**：
  - `remote/features/*.rs`：13 个远程接口文件合计净减 **3,405 行**（例如 `gi.rs` 从 1,457 行降到 83 行、`ssao.rs` 从 420 行降到 111 行、`ibl.rs` 从 375 行降到 28 行、`ssr.rs` 从 326 行降到 22 行）。
  - `driver/render_loop/draw_frame.rs`：从 1,049 行减到 737 行，清空了全部 49 处硬编码追踪原因。
  - `driver/vulkan_lifecycle.rs`：`init_chain!` 从 54 项零散资源精简到 23 项。
  - `driver/resize.rs` 与 `driver/render_loop/prepare/*.rs`：全部切换为调用各功能自治包的 `resize` 与 `Prepared<D>`。
  - `render/mod.rs`：重出口符号从 435 个整理到 341 个，按分层与功能门面分区；全部 13 个 `render/passes/*/mod.rs` 补齐顶部速览说明。
  - `overlay/tool_window/{mod,ssao}.rs`、`driver/upload/*.rs`、`remote/census/frame_dump.rs`：适配 `PostGpu`、`RayTracingGpu` 以及统一参数范围常量 `SSAO_UI_*_RANGE`。
