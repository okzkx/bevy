# 施工计划：feature 模块解耦

> 2026-12-10 初版立案（原编号 11.12，同日迁入步骤 12 改编 12.1）；2026-12-14 按用户新诉求修订口径；**2026-12-14 ✅ 收官（分支 `goal/12.1`，D1～D6 按推荐默认值落定；判定线 8 条中 2～8 实测全过，1 代码口径过/运行期 BRP 实测未跑已如实披露）**。实现与核销见 [12.1 段 README](README.md) 与 [12.1.6-判定线核销](12.1.6-判定线核销.md)，本计划文档只流转状态不回写实现细节。
> 用户原话（2026-12-14）：`/doc-plan-register 12.1 feature 模块解耦，你看看大概要怎么做，一方面是我想让模块之间解耦，另外一方面我想让代码更易于阅读`。
> 入口：[12.1 段 README](README.md)。

**一句话说明**：本段把 `ash_renderer` 各渲染 feature 从“横向切碎在 `driver`/`render`/`overlay`/`remote` 九处中央胶水、协议层穿透底层 GPU ABI”收口为“每个 feature 自持运行时自治包（初始化/resize/提交发布）、自报帧追踪（`Prepared<D>`）、暴露唯一控制面（设置校验/快照/取证）与统一阅读名片”，为后续 12.3 SCGI 优化与 12.4 全仓收口提供低耦合、单跳可读的功能边界；本段零行为变化、不改 91 个 BRP 方法名/参数键/JSON 契约、不改 WGSL/绑定/UBO 布局与九段静态 Vulkan 录制序、不引入动态 `Box<dyn RenderFeature>` 黑盒或通用 RenderGraph、不新增 crate 依赖。

---

## 1. 立项背景与设计总原则

### 1.1 为什么修订 2026-12-10 初版口径

2026-12-10 初版立案是在无补充说明下完成的，仅覆盖了 **BRP 协议层（`remote/features`）↔ 渲染实现（`render/passes`）** 的接触面解耦，并在旧 D1 预留了扩口。结合本次用户明确提出的两大目标——**① 模块之间解耦**、**② 代码更易于阅读**——实测现役源码后发现：

- **`render/passes/` 内部并不乱**：13 个功能目录之间仅有 48 处跨 pass 引用，且绝大多数是管线配方所需的单向 `*_SET_DESC` 布局引用，没有横向互相调用的网状纠缠。
- **真正导致“耦合重 + 难阅读”的根因有两层**：
  1. **对外穿透（协议/UI 层渗透渲染内部 ABI）**：`remote/features/` 直接 import `Context`、`*Targets`、`readback_*` 和数十个布局常量自己解码/抽样；`overlay/tool_window/` 与 `remote/features/` 各自手写参数约束，范围口径分裂两份。
  2. **纵向泄漏（生命周期、帧编排与追踪散落进中央上帝文件）**：想读懂一个 feature（例如 SSAO、SSR、GI）怎么出生、怎么 resize、每帧怎么决定录不录、怎么在提交后更新状态、怎么向面板/BRP 汇报，读者必须在 **8～9 个中央文件**之间来回跳转拼拼图。

### 1.2 核心架构取舍：做什么，坚决不做什么

面对“feature 解耦 + 更易读”，**最大的反模式**是做成动态插件注册表（`Vec<Box<dyn RenderFeature>>`）或动态 RenderGraph：

- **坚决不做动态 `dyn RenderFeature` / 动态 RenderGraph**：本渲染器的九段固定时序、Vulkan 1.3 动态渲染附件切换、显式 image layout 屏障，以及“关档绑 1×1 dummy 保持 pipeline layout 恒定”都是**编译期静态确定**的契约。强行塞进动态分发黑盒会把最值钱的 Vulkan 同步屏障与执行顺序藏起来，反而让代码更难读，还会引发 Rust 借用与生命周期复杂度。
- **采用“静态强类型 + 功能自治门面”的四刀收口法**：保持 `record_frame.rs` 的九段显式 Vulkan 录制不变，把原本泄漏在中央胶水里的**构造/resize/拆除细节、门控与追踪结论、参数校验与 GPU 读回**收归各自 feature，对外只暴露极窄、同构的静态入口。

---

## 2. 现役结构实测（2026-12-14 源码核实，11.4 收官后路径）

以下数据均基于 2026-12-14 `ash_renderer/src/` 现役 checkout 实测（11.4 已收官，路径已按 `core`/`resident`/`passes`/`frame`/`registry` 新目录核实）：

### 2.1 中央胶水与横向切碎现状（可读性核心痛点）

| 痛点位置 | 现役实测事实（源码出处） | 对解耦与阅读的伤害 |
|---|---|---|
| `*Settings` 注册分裂两处 | `driver/mod.rs:83-116` 注册 11 组设置/诊断（共 25 次 `init/insert_resource`）；`driver/vulkan_lifecycle.rs:316-324` 另插 `GiSettings`/`SsaoSettings`/`ReflectionSettings`/`RayTracingSettings` | 看全量功能设置要翻两个文件，无法一眼盘清所有 feature 开关 |
| 初始化与拆除中央瀑布 | `driver/vulkan_lifecycle.rs`（435 行）：手工建全部 `Targets`/`Pipelines`，手工拼 25+1 项 `set_layouts` 数组（182-215 行），`init_chain!` 宏平铺 **53 个**独立资源（380-435 行，外加 `RayTracingExtras` 3 件） | 一个 feature 的 `Targets`/`Pipelines`/`Settings` 散在文件上中下三段；增删/改一个 feature 要同步改 4 处 |
| 窗口 resize 硬编码 | `driver/resize.rs`（126 行）：`rebuild_size_dependent` 接 7 个聚合参数，硬编码 9 处 `rebuild`/`ensure`（且直接读 `reflection_targets.scale()` 等内部细节） | resize 层必须了解每个 feature 的参数形状与内部状态 |
| 帧循环巨型编排 + 猜追踪原因 | `driver/render_loop/frame_input.rs`（105 行，26 个子束字段）+ `draw_frame.rs`（1,049 行）：内含各 feature 内部门控/提交后手动 `mark_written`（576-594 行），以及结尾 **310 行（650-960 行）、77 处**硬编码 `frame_trace.mark*` if-else 链 | `draw_frame.rs` 既当导演又当每个 feature 的翻译官；改一个门控条件要同时改 `prepare/` 和 `draw_frame.rs` 末尾 300 行猜原因代码，极易漂移 |
| 渲染层平铺裸露 | `render/mod.rs`（242 行）：**86 条** `pub use` / `pub(crate) use` 把内部 `Targets`、`Pipelines`、布局常量、`readback_*` 全平铺到 `crate::render::*` | 没有任何封装壁垒，上层随时可以直接摸到任意内部零件 |
| 协议层与 UI 层参数口径分裂 | 例：`overlay/tool_window/ssao.rs:30` 滑杆 `radius_m` 限 `0.05..=2.0`，`remote/features/ssao.rs:82` 校验 `radius_m` 为 `(0, 10]`；`overlay/tool_window/mod.rs`（759 行）巨型 `ToolWindowParams` 直接引用 30+ 个 `render` 类型 | 改参数边界要改两处，且两处数值已经不一致 |

### 2.2 协议适配层（`remote/features`）穿透深度实测

- 规模：`ash_renderer/src/remote/features/` 共 **16 个功能模块 + `mod.rs` = 17 个文件**，`remote/mod.rs`（267 行）经链式 `with_method_main` 注册 **91 个** BRP 方法（单点注册）。
- 隔离性：`remote/features/` 内部各模块之间零交叉 import（横向已干净），问题只在对 `render` 的纵向穿透。
- 按穿透深度分三层：

| 层 | 模块 | 现役源码实测证据（2026-12-14） | 收口目标 |
|---|---|---|---|
| ① 纯设置 / 仅读诊断 | `sky`（`SkySettings`）、`grading`（`ColorGradingSettings`/`AutoWbState`/`TodGradeState`/`GRADING_PRESETS`）、`gap`（`MAX_LOD_LEVELS`）、`shadow`/`lod`/`residency`/`cull`/`draw_stats` | 基本已是纯数据，仅少数参数范围校验重复 | 校验收归 feature 的 `apply_settings`，协议层只做 serde + JSON |
| ② 布局常量与位域解码 | `gi`（1,457 行，import 约 50 个 `render` 符号：16 个 `COUNTER_*`、12 个 `GI_*`/`PATCH_*`/`RING_*` 常量 + `SurfaceCacheTable`/`Context`/`FramePool`）、`ibl`（`IBL_*` 常量 + 采样器键）、`color_scope`（`COLOR_SCOPE_*` 常量）、`ray_tracing`（`BLAS/TLAS` 常量）、`cluster`（`TRANSPARENT_CAPACITY`/`LIGHT_*`） | 协议层手算 buffer 偏移、手解 counter 位域，改布局两处同炸 | 常量与解码收进各 feature 的 `*_port.rs`，协议层只拿具名结构体 |
| ③ GPU 资源读回 | `ssao`（420 行）、`ssr`（326 行）、`ibl`、`ray_tracing`（315 行）、`cluster`（345 行）、`render_settings`（242 行） | 直接 import `Context`、`*Targets`、`readback_image_region`/`readback_buffer`，读回抽样策略（如 SSAO 1/16 抽样）写在协议壳里 | 读回与抽样策略收归 feature 控制面函数，协议层零 GPU 句柄 import |

### 2.3 `render/passes/` 内部跨模块依赖核实

实测 `ash_renderer/src/render/passes/`（13 个功能目录，63 个 `.rs` 文件）内共有 **48 处** `use crate::render::passes::`：
- 绝大多数是跨模块引用 `*_SET_DESC`（管线配方声明所必需）或模块内部自引用；
- 真实跨功能逻辑依赖极少且均为单向：`ibl/environment.rs → sky::SkySettings`、`gi/volume.rs → ibl::octahedral`、`gi/mod.rs → post::smaa::LDR_FORMAT`。
- **结论**：`render/passes/` 的核心功能切分是健康的，本段**不需要**重拆 `passes` 目录拓扑或合并 pass。

---

## 3. 目标架构：四刀收口法（解耦 + 易读）

### 3.1 目标分层与单向依赖图

```text
remote/features/<feature>.rs        overlay/tool_window/<feature>.rs
  纯协议壳：serde + 调控制面 + JSON      纯 UI 页：读快照 + 用同源范围常量写设置
          │                                       │
          └───────────────┐       ┌───────────────┘
                          ▼       ▼
                  crate::render（窄门面重出口）
            只暴露：<Feature>Settings / <Feature>Gpu / <Feature>Port / <Feature>FrameDraw
                          │
        ┌─────────────────┴─────────────────┐
        ▼                                   ▼
driver（瘦编排层）                   render/passes/<feature>/（自治功能模块）
- 统一注册 Settings                  - mod.rs：名片注释 + <Feature>Gpu（Targets+Pipelines+状态）
- vulkan_lifecycle：两阶段组装         - *_settings.rs：参数定义 + 范围常量 + apply_patch 校验
- resize：逐功能调 .resize()          - *_targets.rs / *_pipelines.rs / *_frame_draw.rs
- draw_frame：备料收 Prepared<D>      - *_port.rs（按需）：snapshot / stats / census / dump
  + 统一落 trace + 调 on_submitted   （严禁反向 import driver / overlay / remote）
        │
        ▼
render/frame/record_frame.rs（保留九段显式静态录制与同步屏障，不搞动态黑盒）
```

### 3.2 第一刀：Feature 运行时自治与生命周期收口（解耦 `driver` 中央瀑布）

把零散平铺在 World 里的同功能 GPU 资源收敛成**每功能一个运行时包**（按生命周期保持「纯设置」与「GPU 资源」两分离，避免只读设置与可变 GPU 借用冲突）：

1. **统一 Settings 注册入口**：
   - 新增 `render::register_feature_settings(app)`（或按功能清单逐项注册），把目前散落在 `driver/mod.rs:83-116` 与 `driver/vulkan_lifecycle.rs:316-324` 的全部 `*Settings` 收到同一张清单里（`RayTracingSettings` 等依赖设备探测的初始值在 `init_vulkan` 时更新，但资源注册归口一处）。
2. **每功能自治 GPU 包（`<Feature>Gpu`）**：
   - 将同属一个 feature 的 `Targets` + `Pipelines` + 帧级小状态（如 `SsaoTargets` + `SsaoPipelines` + 帧号，或 `ReflectionTargets` + 三条管线）收成单个 `#[derive(Resource)] pub struct <Feature>Gpu`。
   - **字段声明顺序即拆除顺序**：Rust 按结构体字段声明顺次 `Drop`，将 `pipelines` 放在 `targets` 之前，拆除安全由类型自身保证；`driver/vulkan_lifecycle.rs` 的 `init_chain!` 从 **53 项**大幅收敛为**十余个自治模块**。
   - **两阶段初始化适配现役 `SetLayouts` 依赖**（不改变 Vulkan 创建顺序）：
     - Phase A：创建各功能 `Targets`（或 `StageA`），由各功能自己提供 `set_layouts(&self) -> &[SetLayoutHandle]`，拼装全局 `SetLayouts`；
     - Phase B：调用 `<Feature>Gpu::new(ctx, targets, &set_layouts)` 装配完整运行时资源。
   - **统一 `resize(&mut self, ctx, extent)`**：每个尺寸相关 feature 自持幂等 `resize` 方法；`driver/resize.rs` 只按深度依赖序逐行调用 `feature.resize(ctx, extent)?`，不再读取 `reflection_targets.scale()` 等内部字段。

> 注：纯基础底座（`Context`/`Swapchain`/`FramePool`/`Uploader`/`MeshPool`/`ImageCache`/`BindlessTextureTable`/`InstanceTable`）不属于可选 feature，保持原独立资源不变；`GBuffer` / `Post` 等按真实依赖序保留清晰界限，不为凑整齐强行硬塞。

### 3.3 第二刀：帧编排瘦身与自报追踪（让 `draw_frame.rs` 一屏读懂骨架）

1. **引入轻量 `Prepared<D>` 返回值**：
   ```rust
   pub struct Prepared<D> {
       pub draw: Option<D>,
       pub trace: SegmentOutcome, // Recorded / Disabled(&'static str) / AutoSkipped(&'static str)
   }
   ```
   - 每个 feature 的 `prepare(...)` 在决定返回 `Some(draw)` 还是 `None` 的**同一行**，直接填写自己的 `SegmentOutcome` 原因；
   - `draw_frame.rs` 不再在文件末尾用 **310 行、77 处** if-else 事后猜测每个 feature 为什么跳过——改为在备料点或统一收尾处用几行 `frame_trace.apply(SegmentId::X, prep.trace)` 落账，**消除整段 310 行硬编码猜原因代码**，彻底杜绝“门控改了但面板原因没同步”的漂移问题。
2. **提交后发布收归 feature**：
   - `draw_frame.rs:576-594` 中提交后的 `gi.tables.mark_frame_submitted(...)`、`gi.scgi.mark_written()`、`ssao_targets.mark_written(slot)`、`reflection_targets.mark_written(slot)` 收为各自 feature 的 `on_submitted(slot, ...)` 方法。
   - 保留 `draw_frame.rs` 末尾既有的顺序不变量单测（`scgi_initialization_is_published_only_after_successful_submission` 等），确保发布仍在 `record_frame` 提交成功之后。
3. **保留九段静态录制**：
   - `record_frame.rs` 的九段顺序、`RenderFeatures<'a>` 字段序与显式 Vulkan 屏障**不抽象成动态循环**，确保任何读渲染代码的人打开 `record_frame.rs` 就能直接看到整帧的 GPU 执行与屏障顺序。

### 3.4 第三刀：控制面三件套收口 `remote/features` 与 `overlay` 参数真源

沿用 `11.5.4`（Light 转发 + 重导出裁剪）已验证的模式，为每个 feature 建立窄控制面：

1. **参数更新与单一校验源（`*_settings.rs`）**：
   - 参数合法范围写成具名常量（如 `SSAO_RADIUS_RANGE`、`SSAO_STEPS_RANGE`）与 `apply_patch(&mut self, patch) -> Result<(), &'static str>`；
   - `remote/features/<feature>.rs` 反序列化 JSON 后直接调用 `apply_patch`，不再重复手写边界判断与错误分支；
   - `overlay/tool_window/<feature>.rs` 的 UI 滑杆范围复用同一组常量或清晰标注 UI 推荐子区间（消除无意分裂）。
2. **只读状态快照（`snapshot`）**：
   - 返回纯 Rust 数据结构（无 Vulkan 句柄、无 `Context`），供 `remote` 与 `overlay` 共用。
3. **GPU 读回与对账取证（`*_port.rs`，仅对有读回/解码的 feature 设立）**：
   - 把 `ssao`/`ssr`/`gi`/`ibl`/`ray_tracing`/`cluster`/`render_settings`/`color_scope` 散落在 `remote/features/` 里的 `readback_image_region`/`readback_buffer`、位域解包、1/16 抽样、50+ 布局常量全部收进各自 `render/passes/<feature>/<feature>_port.rs`；
   - 迁移后 `remote/features/<feature>.rs` 只做“serde 参数解析 → 调 feature 控制面 → 拼 JSON / 错误串”，`remote/features/gi.rs` 从 1,457 行大幅瘦身为纯协议壳。

### 3.5 第四刀：统一阅读名片与 `render/mod.rs` 门面收窄（直接提升可读性）

1. **统一 `render/passes/<feature>/` 目录阅读约定**（按需存在，不为空壳建文件，遵守《[代码生成规范](../../../../rules/代码生成规范.md)》§2.1/§2.2）：
   - `mod.rs`：第一屏写清“九段位置 / 输入输出 / 关档等价策略 / 子文件表” + 导出门面（`<Feature>Gpu`、`<Feature>Settings`、`<Feature>FrameDraw`、控制面函数）；
   - `<feature>_settings.rs`：设置结构体 + 范围常量 + `apply_patch`；
   - `<feature>_targets.rs` / `<feature>_pipelines.rs` / `<feature>_frame_draw.rs`：保留 11.6 既有全称命名；
   - `<feature>_port.rs`（仅对有读回/解码/复杂快照的功能设立）：只读快照、GPU 读回与 census 对账。
2. **`render/mod.rs` 重出口按门面分层收窄**：
   - 按功能门面分块组织 `pub use`，删除已被控制面和 `<Feature>Gpu` 吸收的内部布局常量、子管线类型、底层读回助手重出口（`git grep` 逐条核销，保留/删除两份清单归档）。
3. **改前 vs 改后直观对照（以 `ssao` 为例）**：

| 维度 | 改前（现役） | 改后（12.1 目标） |
|---|---|---|
| 初始化 / 拆除 | `vulkan_lifecycle.rs` 散落 `SsaoTargets` + `SsaoPipelines` + `SsaoSettings` 三处 | `SsaoGpu` 单资源自治（字段序即拆除序），`SsaoSettings` 进统一注册清单 |
| resize | `driver/resize.rs` 专门接 `ssao_targets: &mut SsaoTargets` 调 `ensure` | `ssao.resize(ctx, extent)?` |
| 帧备料与追踪 | `prepare_ssao` 回 `Option<SsaoFrameDraw>`；`draw_frame.rs:817-831` 另写 15 行猜原因；`draw_frame.rs:588` 手调 `ssao_targets.mark_written(slot)` | `ssao.prepare(...)` 回 `Prepared<SsaoFrameDraw>`（自带原因）；提交后调 `ssao.on_submitted(slot)` |
| BRP / UI | `remote/features/ssao.rs`（420 行）import `Context`/`SsaoTargets`/`readback_image_region`，自己 1/16 抽样；滑杆范围与 BRP 校验不一致 | `passes/ssao/ssao_port.rs` 管读回抽样，`ssao_settings.rs` 管唯一校验范围；`remote/features/ssao.rs` 只剩薄协议壳 |
| 阅读路径 | 读懂 SSAO 要跳 8 个文件 | 进 `render/passes/ssao/mod.rs` 一屏看全；看协议进 `remote/features/ssao.rs`；看 UI 进 `overlay/tool_window/ssao.rs` |

---

## 4. 分阶段实施路线（试点先行，按批核销）

> 每批独立编译、测试、核销，可按批次独立提交（获用户授权时），任意批次后工程都保持可运行、零回退。

### 12.1.1 全量盘点、基线冻结与方案定案（只读，不改代码）

- 按 11.4 新目录重核全量清单，产出 `12.1.1-基线与依赖面盘点.md`：
  1. 13 个 `render/passes/` 功能的运行时资源分组表（哪些收成 `<Feature>Gpu`，哪些保留底座独立资源）；
  2. 16 个 `remote/features/` 模块的逐文件 import 清单与三层分类（纯设置 / 布局常量 / GPU 读回），以及 **91 个 BRP 方法**的完整方法名、参数键、返回 JSON 字段基线；
  3. `driver/mod.rs` + `vulkan_lifecycle.rs` + `resize.rs` + `draw_frame.rs`（77 处 `frame_trace.mark*`）的逐项归属映射；
  4. `overlay/tool_window/` 与 `remote/features/` 参数范围差异核对表；
  5. 冻结验收基线：`cargo test -p ash_renderer --lib` 通过数、`cargo clippy -p ash_renderer` 告警数、`render/mod.rs` 现役 86 条 `pub use` 清单。

### 12.1.2 骨架落地 + `ssao` 端到端试点（验证四刀全链路）

- 建立极薄公共类型 `Prepared<D>`（及 `SegmentOutcome`）和统一 `register_feature_settings(app)` 入口；
- 选职责最干净、同时覆盖“Targets + Pipelines + resize + trace + 读回抽样 + UI/BRP 范围分裂”的 **`ssao`** 做全套四刀试点：
  - `SsaoGpu` 收拢 `Targets + Pipelines + frame_index`，提供 `resize` / `prepare -> Prepared<SsaoFrameDraw>` / `on_submitted`；
  - `ssao_settings.rs` 统一范围常量与 `apply_patch`；`ssao_port.rs` 收走 1/16 抽样与全图读回；
  - `remote/features/ssao.rs` 清零 `Context`/`SsaoTargets`/`readback_image_region` import，JSON 字段逐字不变；
  - `overlay/tool_window/ssao.rs` 对齐同源范围口径；
  - `draw_frame.rs` 删除 SSAO 的 `frame_trace` 猜原因分支与手工 `mark_written`。
- **试点复盘闸门**：核对代码行数、可读性、借用流畅度，确认模板好用再铺开；不好用立即微调，不把坏抽象复制到 15 个模块。

### 12.1.3 `gi` 深度试点（拿下最大硬骨头）

- 对全仓最重的 feature（`remote/features/gi.rs` 1,457 行 + 约 50 个 `render` 符号 + 复杂门控与提交发布）执行四刀迁移：
  - `passes/gi/gi_port.rs` 收走 16 个 `COUNTER_*` + 12 个 `GI_*`/`PATCH_*`/`RING_*` 解码、`gi_stats`/`gi_census`/`gi_estimate_probe`/`scgi_stats`/`scgi_low_probe` 的底层读回与校验；
  - `GiGpu`（或清晰拆分的 `GiRuntime`）收拢 `GiPipelines`/`SurfaceCacheTable`/`GiSetLayout`/`ScgiTargets`，统一 `on_submitted` 与 `Prepared<GiFrameDraw>` 追踪自报；
  - 严格保持 `draw_frame.rs` 中 SCGI `mark_written` / `mark_frame_submitted` 在 `record_frame` 之后发布的既有单测全绿；
  - `remote/features/gi.rs` 瘦为纯协议壳，全部 7 个 GI BRP 方法 JSON 逐字不变。

### 12.1.4 批量迁移（按耦合层分三批推进）

- **批次 A（中等读回 + resize 型）**：`reflection (ssr)` → `ray_tracing` → `ibl` + `sky` → `shadow`；
- **批次 B（后处理链与光照/透明型）**：`post`（`bloom` / `exposure` / `color_scope` / `color_grading` / `smaa` / `render_settings`）→ `lighting (cluster)` → `transparent`；
- **批次 C（可见性链与纯设置核对）**：`visibility`（`cull` / `occlusion` / `hiz` / `lod` / `indirect`）→ `gap` / `residency` / `draw_stats`。
- 每批独立完成：运行时包 + `Prepared<D>` 自报追踪 + `remote/features` 瘦身 + 参数范围同源核对 + 当批单测与 clippy 全绿。

### 12.1.5 编排收口与 `render/mod.rs` 门面裁剪

- `driver/vulkan_lifecycle.rs`、`driver/resize.rs`、`driver/render_loop/draw_frame.rs` 收口复核：
  - 确认 `draw_frame.rs` 末尾 310 行硬编码 `frame_trace` 瀑布已由各 feature 的 `Prepared<D>` 替代，主流程一屏可读；
  - 确认 `*Settings` 全部归口统一注册清单，不再分裂在 `driver/mod.rs` 与 `vulkan_lifecycle.rs` 两处；
  - 确认 `init_chain!` 仅保留底座与自治 feature 包，拆除序清晰无环；
- 按 D5 收窄 `render/mod.rs` 重出口：删除已被 `<Feature>Gpu` 与 `*_port` 替代的内部常量/子资源/读回助手重出口，`git grep` 逐条验证 `driver`/`overlay`/`remote` 零残留，归档“保留清单 + 删除清单”；
- 核对每个 `render/passes/<feature>/mod.rs` 的阅读名片注释（九段位置/输入输出/关档策略/文件表），遵守《[代码生成规范](../../../../rules/代码生成规范.md)》§3。

### 12.1.6 验收核销与依赖面归档

- 跑齐 `cargo check` / `cargo test -p ash_renderer --lib` / `cargo clippy -p ash_renderer --all-targets`；
- 产出依赖面收口对照表（`remote/features`、`overlay/tool_window`、`driver` 对 `render` 的依赖前后对比）与判定线核销记录；
- 若有运行实例，补跑 BRP 91 方法抽检与画面回归；无运行实例按既定口径明示“未运行”，不冒充已过。

---

## 5. 判定线（草案，待拍板后转正）

1. **BRP 契约逐字不变**：91 个 BRP 方法名、参数键、JSON 字段名与取值逐字不变（对照 12.1.1 基线；无运行实例时按代码口径核销并明示“未运行”）。
2. **协议层零穿透**：`remote/features/` 对渲染内部布局常量（`COUNTER_*`/`GI_*`/`IBL_*`/`COLOR_SCOPE_*` 等）、GPU 资源类型（`*Targets`/`*Pipelines`/`SurfaceCacheTable` 等）、`Context`、`readback_*` 的直接 import 归零；确需保留的白名单（如 `PerfLedger` 只读）逐条登记。
3. **追踪与编排解耦**：`draw_frame.rs` 末尾 310 行/77 处硬编码 `frame_trace.mark*` 猜原因链全部下沉为各 feature 自报 `Prepared<D>`（底座段如 GBuffer/Composite/Submit 除外）；`*Settings` 注册收敛至单一入口，不再分裂在 `driver/mod.rs` 与 `vulkan_lifecycle.rs`。
4. **生命周期自治**：`vulkan_lifecycle.rs` 中各试点/迁移 feature 收敛为单资源 `<Feature>Gpu`（字段序保拆除序），`driver/resize.rs` 只调各 feature 幂等 `resize`，不访问内部策略字段。
5. **参数口径单一真源**：`remote/features` 与 `overlay/tool_window` 的参数范围约束不再无意分裂（如 SSAO `radius_m` 冲突闭合）；未知键拒绝、越界拒绝、缺省不动与 `params.rs` 错误语义不变。
6. **分层方向不反转**：`render/` 不得反向 import `driver`/`overlay`/`remote`/`scene`；`render/passes/` 内部不新增循环依赖（`git grep` 实测零命中）。
7. **门面收窄有账**：`render/mod.rs` 重出口按门面分类裁剪，删除项逐条 `git grep` 归零，保留/删除两份清单归档；每个迁移 feature 的 `mod.rs` 带统一阅读名片。
8. **编译与测试零回退**：`cargo check` 全过、`cargo test -p ash_renderer --lib` 通过数不减且既有顺序不变量测试全绿、`cargo clippy -p ash_renderer` 零新增 warning；WGSL/UBO/绑定布局零改动；未测运行期项如实披露。

---

## 6. 待用户拍板（D1～D6）

以下 6 项在开工前由用户确认（括号内为推荐默认值）：

- **D1 范围口径（四刀全做 vs 分步拆段）**：
  - **推荐（全做，纳入 12.1）**：按本文四刀（① 运行时自治 `<Feature>Gpu` + 统一设置注册 + `resize`；② `Prepared<D>` 消除 `draw_frame.rs` 310 行猜原因；③ `remote/features` 控制面三件套 + UI 范围同源；④ 统一阅读名片 + `render/mod.rs` 收窄）完整落地，同时达成“解耦”和“易读”。
  - **备选（拆两段）**：12.1 只做协议控制面 + `render/mod.rs` 收窄（原初版范围），把 `driver` 生命周期与 `draw_frame` 瘦身另立一段。
- **D2 自治包粒度（`<Feature>Gpu` 合并范围）**：
  - **推荐**：常规独立可选功能（`ssao`/`reflection`/`gi`/`ray_tracing`/`shadow`/`ibl`/`transparent`/`lighting(cluster)`/`visibility` 各子单元）收成 `<Feature>Gpu`；`post` 链因内部子功能独立开关较多，保留 `PostChainGpu` 或按子功能分组在 12.1.1 盘点拍板；`Context`/`Swapchain`/`FramePool`/`MeshPool`/`ImageCache`/`BindlessTextureTable`/`InstanceTable` 等共享底座保持独立，不硬套。
- **D3 公共抽象程度（零 dyn vs 极薄静态 Trait）**：
  - **推荐（零 dyn、纯静态约定 + `Prepared<D>` 小泛型）**：不使用 `Box<dyn RenderFeature>`，不建动态插件注册表，不改 `record_frame.rs` 九段显式静态录制，确保 Vulkan 屏障与执行序一目了然。
- **D4 `overlay/tool_window` 改动幅度**：
  - **推荐（轻量对齐，不重写 UI）**：本段只让 `overlay` 复用 feature 的参数范围常量与只读快照（解决口径分裂、减少直读内部状态），不做 `ToolWindowParams` 的 UI 架构重写或界面改版；若需大改 `overlay/tool_window/mod.rs`（759 行），留给 12.4 或单独立段。
- **D5 `render/mod.rs` 重出口收窄幅度**：
  - **推荐（门面化收窄）**：随着 `<Feature>Gpu` 与 `*_port` 落地，同步删除外部不再需要的内部子资源、布局常量与读回助手重出口（`driver`/`overlay`/`remote` 三面一并核销，留完整删留清单）。
- **D6 与 12.3（SCGI 执行速度优化）的先后顺序**：
  - **推荐（12.1 先于 12.3，或 12.1.3 GI 试点先落地）**：先理清 GI 的 `GiGpu`/`gi_port`/`Prepared<GiFrameDraw>` 边界，12.3 再在其上做跨帧轮转与四段 ledger 归因，避免改两遍；若想立刻先测 12.3 性能，也可先完成 12.1.1～12.1.2 与非 GI 批次，12.1.3 排在 12.3 后。

---

## 7. 边界（明确本段不主张什么）

- **零行为与零画质变化**：不改渲染结果、不改 WGSL（80 个）、不改着色器绑定/set 序、不改 UBO/记录字节布局（如 `LightRecord`）、不改九段 GPU 录制顺序与屏障语义。
- **零协议破坏**：91 个 BRP 方法名、参数键、返回 JSON 字段与错误语义逐字不变。
- **不引入过度抽象**：不造 `Box<dyn RenderFeature>` 插件系统、不造通用 RenderGraph、不引入宏/反射自动生成 port、不新增 crate 依赖。
- **不推翻 11.4 / 11.6 已收官定案**：不重排 `render` 的 `core / resident / passes / frame / registry` 分层拓扑，不把 `passes` 拆成独立 crate；新增文件严格遵循 11.6 完整主角名词命名（如 `ssao_settings.rs`、`ssao_port.rs`、`gi_port.rs`）。
- **与 12.2 / 12.3 / 12.4 分工清晰**：
  - 不碰自由相机交互（归 12.2）；
  - 不改 SCGI 执行侧性能算法与门控策略（归 12.3）；
  - 不做全仓剩余超大单文件拆分、11.3 遗留 82 个共享类型全量拆文件、生产 `panic!`/`expect` 与版本号注释全仓清扫（归 12.4；12.4 开工时以 12.1～12.3 收官后的新基线重跑盘点）。

---

## 8. 风险与回退

- **借用冲突风险（高概率，易控）**：把 `Targets` + `Pipelines` 合成 `<Feature>Gpu` 后，若同一处需要同时可变借用 `targets` 和不可变借用 `pipelines`（例如 `prepare`），解决方法是把 `prepare` 做成 `&mut self` 方法在结构体内部拆字段借用（Rust 允许 `&mut self` 内按字段独立借用），天然比外部拆开传两个 `Res`/`ResMut` 更清爽！
- **跨 feature 共享借用（如 `FramePool::depth` 与 `Hiz`/`GBuffer`）**：`resize` 时 `GBuffer` 依赖已重建的 `depth_view`、`Hi-Z` 依赖 `depth_image`；这类显式依赖直接作为 `resize` 方法参数传入（例如 `gbuffer.resize(ctx, extent, &depth_views)`），依赖关系在函数签名上一目了然，绝不隐藏进全局状态。
- **SCGI 提交后发布顺序红线**：`draw_frame.rs` 现有单测锁死了 `mark_written` / `mark_frame_submitted` 必须在 `record_frame` 之后；收成 `on_submitted` 后须同步保留等价单测。
- **无运行实例时的验证缺口**：若施工期无运行实例，91 个 BRP 方法的 JSON 契约须通过 12.1.1 逐字段文本对照 + 单元测试核销，并如实披露“未做运行期实测”。
- **回退**：分批（试点 → 批次 A/B/C → 收口）推进，不动数据布局与协议，任一批次均可独立回退且无迁移成本。

---

## 9. 材料

- 先例：[11.5.4 GI 与 BRP 改走转发](../../11-代码学习和结构优化/11.5-Light代码优化/11.5.4-GI与BRP改走转发.md)、[11.4 施工计划：resident 与 layout 结构优化](../../11-代码学习和结构优化/11.4-resident与layout结构优化/施工计划：resident与layout结构优化.md)（已收官）。
- 规范：[代码生成规范](../../../../rules/代码生成规范.md)（§2.1 模块分组 / §2.2 一类型一文件与主角名词 / §2.3 封装后一行一功能 / §3 注释规则）、[System 错误处理规范](../../../../rules/System错误处理规范.md)。
- 相邻计划：[12.3 施工计划：SCGI 全量优化](../12.3-SCGI全量优化/施工计划：SCGI全量优化.md)、[12.4 施工计划：阴影全量优化](../12.4-阴影全量优化/施工计划：阴影全量优化.md)、[12.5 施工计划：全量整理重构优化](../12.5-全量整理重构优化/施工计划：全量整理重构优化.md)（原 12.4）。
- 代码入口：[render/mod.rs](../../../../../ash_renderer/src/render/mod.rs)、[render/passes/mod.rs](../../../../../ash_renderer/src/render/passes/mod.rs)、[render/frame/render_features.rs](../../../../../ash_renderer/src/render/frame/render_features.rs)、[render/frame/record_frame.rs](../../../../../ash_renderer/src/render/frame/record_frame.rs)、[driver/mod.rs](../../../../../ash_renderer/src/driver/mod.rs)、[driver/vulkan_lifecycle.rs](../../../../../ash_renderer/src/driver/vulkan_lifecycle.rs)、[driver/resize.rs](../../../../../ash_renderer/src/driver/resize.rs)、[driver/render_loop/draw_frame.rs](../../../../../ash_renderer/src/driver/render_loop/draw_frame.rs)、[overlay/tool_window/mod.rs](../../../../../ash_renderer/src/overlay/tool_window/mod.rs)、[remote/mod.rs](../../../../../ash_renderer/src/remote/mod.rs)、[remote/features/](../../../../../ash_renderer/src/remote/features/)。
