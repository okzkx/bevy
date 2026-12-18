# src 顶层目录依赖分层

> **架构演进说明**：本文记录的是步骤 13 单包时期 `ash_renderer/src/` 的六大顶层模块依赖分层，核心单向依赖原则至今未变；在步骤 `15.11`～`15.12` 中，这套逻辑分层已正式升级为 **9 个业务包 + 2 个工具包**的 Cargo 编译期物理硬隔离。查阅现役多包依赖图、粗粒度拆分依据以及为什么 `driver` / `registry` / `main.rs` 留在最外层主包，请直接看 [工作区分包策略](../工程方法/工作区分包策略.md)。

打开 `ash_renderer/src/`，顶层只有六个子目录和一个入口文件 `main.rs`。如果这些模块彼此乱引用，很快就会变成一团改一处崩十处的循环依赖。这篇索引交代清楚六个顶层模块各自管什么、谁能依赖谁、模块内部怎么分层，以及以后新增代码时该把依赖指向哪里。

**`ash_renderer/src/` 的六个顶层目录保持严格的单向无环依赖：所有箭头一律向下，底层永远不知道上层的存在；`overlay`、`remote`、`scene` 全部做到零 `ash::vk` 依赖，底层 Vulkan 细节完全收在 `render` 层内。**

![ash_renderer 模块自下而上依赖分层](../../阅读路线/_assets/module-dependency-layers.png)

```text
main.rs（纯插件装配入口，零业务逻辑，零 Vulkan 调用）
  ├── driver（帧编排与生命周期）──► overlay（egui 调试 UI，零 ash::vk）──┐
  │     │                          remote（BRP 远程通道，零 ash::vk）───┤
  │     └──────────────────────────────────────────────────────────────┴─► scene（ECS 场景机制，零 ash::vk）
  │                                                                          ──► render（Vulkan 资源与录制）
  │                                                                                ──► common（横切工具层）
```

`remote` 与 `driver` 各自独立成根，都不被其他顶层模块引用，由 `main.rs` 统一装配；`overlay` 与 `remote` 之间互不引用，也不反向依赖 `driver`。

## 1. 六个顶层模块的依赖矩阵

以下依赖关系核对自步骤 13 收官后的现行代码（按各目录内 `crate::` 跨模块引用实测）：

| 目录 | 依赖哪些顶层模块 | 被谁依赖 | 核心职责 |
|---|---|---|---|
| `common` | 无 | `render`、`driver`、`scene`、`remote`、`overlay` | 零业务依赖的公共工具层：字节打包（`bytes`）、类型化错误与统一错误通道（`error`）、错误处理语法糖（`error_syntax`）、一次性日志开关（`once_log`）、PPM 写盘（`ppm`） |
| `render` | `common` | `scene`、`overlay`、`remote`、`driver` | Vulkan 执行层：设备与管线地基（`core`）、常驻 GPU 资源池与描述符表（`resident`）、13 个功能渲染包（`passes`）、帧槽与整帧录制（`frame`）、性能计时与追踪（`stats`）、布局契约登记表（`registry`） |
| `scene` | `render`、`common` | `overlay`、`remote`、`driver` | 纯 ECS 侧场景层（零 `ash::vk`）：分通用机制侧 `mechanism`（五个无环子目录）与业务内容侧 `content`；对外仅暴露 12 个插件给 `main.rs` |
| `overlay` | `render`、`scene`、`common` | `driver` | egui 调试界面（零 `ash::vk`）：负责输入桥、按需 pass 驱动、工具窗口和绘制流组装；全部 Vulkan 对象交给 `render::OverlayGpu` 托管 |
| `remote` | `scene`、`render`、`common` | 无（由 `main.rs` 直接装配） | BRP 远程控制通道（零 `ash::vk`，93 个自定义方法）：写操作复用 `scene` 机制层，读数与 GPU 读回全部委托 `render` 各控制面（`*_port`） |
| `driver` | `common`、`render`、`scene`、`overlay` | 无（`main.rs` 装配） | 帧编排与宿主桥：Vulkan 初始化与拆除、四阶段帧循环、DrawList 组装、资产上传与 BCn 烘焙、帧率同步与窗口缩放 |

## 2. 撑起整套架构的四条规则

### 2.1 执行层与决策层分开，箭头永远向下

`render` 层只认数据格式、缓冲句柄和录制契约（如 `RenderFeatures`、`SceneResources`），完全不知道业务上谁在画、画的是什么场景。它只向下依赖 `common` 的工具样板；像 `RenderFeatures` 和 `SceneResources` 这类跨层入参结构直接定义在消费方 `render/frame/` 旁边，契约跟着消费方走。

当底层模块需要让上层排在自己之前或之后运行时，底层只暴露一个 `SystemSet` 标签（例如 `scene::ResidencySet`、`scene::PointerCaptureSet`），由上层去声明排序，底层绝不反向引用上层。

### 2.2 `render/passes/` 十三个功能域统一四层自治

`render` 内部同样是一棵严格单向的分层树：`core`（零上层引用）← `resident` ← `passes` ← `frame`，另外 `stats` 与 `registry` 旁挂其侧。

`render/passes/` 下共有 **13 个渲染功能域**：`visibility`、`gbuffer`、`shadow`、`lighting`、`transparent`、`post`、`sky`、`ibl`、`ssao`、`reflection`、`gi`、`ray_tracing`、`overlay`。每个功能域都以四层自治结构组织（轻量模块省略空目录）：

- `config/`：配置结构体、质量档位、参数取值范围（egui 与 BRP 的唯一参数来源）；
- `resources/`：该功能私有的纹理目标、缓冲与管线集合；
- `passes/`：具体的录制逻辑与调度；
- `port/`：对外暴露的窄控制面（参数校验、统计快照、受控 GPU 读回与解码）；
- `<feature>_gpu.rs`：唯一的 GPU 运行时聚合资源（例如 `IblGpu`、`OverlayGpu`、`ShadowGpu`、`GiGpu`）。

上层（`driver` / `overlay` / `remote` / `scene`）只能消费 `render/mod.rs` 重出口的类型和 `*_port` 控制面，禁止绕过门面直伸进功能内部；13 个功能域之间也不存在跨功能循环依赖。

### 2.3 `scene` 内部五目录无环，只做极少量只读穿透

`scene/mechanism/` 下按职责分为 `assets`、`editing`、`generation`、`host`、`interaction` 五个子目录，**彼此之间零交叉引用，严格无环**。`scene` 全模块零 `ash::vk` 调用，对外 `pub` API 收窄到 12 个 `*Plugin`，跨层内部协作统一使用 `pub(crate)`。

`scene → render` 是业务层向下查询渲染状态的合法单向依赖，集中在少数几处：

- `scene/content/camera.rs` 引用 `render::ExposureSettings`；
- `scene/mechanism/assets/` 的驻留与快照逻辑查询 `MeshPool`、`ImageCache`、`Swapchain`、`LodSettings`、`conservative_world_aabb`、`visibility_port::frustum_planes`、`visibility_port::decode_lod_gap_bits`；
- 4 个 LOD 相关文件（`lod_groups.rs`、`lod_demand.rs`、`residency_settings.rs`、`generation/lod_ladder.rs`）引用 `render::MAX_LOD_LEVELS`。

### 2.4 `overlay` 与 `remote` 彻底剥离底层 Vulkan，`driver` 只做编排

步骤 13 重构之后，`overlay` 和 `remote` 都变成了彻底脱离底层图形 API 的纯上层模块：

- **`overlay` 零 `ash::vk`**：原本散在 `overlay` 里的管线、动态顶点环和图集 GPU 回收逻辑，已全部收进 `render/passes/overlay/overlay_gpu.rs` 的 `OverlayGpu`。`overlay/framework/paint.rs` 只调 `OverlayGpu` 的纯 Rust 字节与数组接口；`driver` 对 `overlay` 的唯一调用点在 `driver/render_loop/prepare/overlay.rs` 调用 `paint_overlay`。
- **`remote` 零 `ash::vk`、零裸 GPU 读回**：全部 93 个自定义 BRP 方法只做 JSON 协议解析与返回；写场景全部复用 `scene/mechanism/` 封装，读 GPU 统计或导图全部走 `render` 的 `*_port` 控制面（如 `post_port::readback_ldr_frame`、`ring_census_port::read_ring_census`）。
- **`driver` 专心做帧编排**：`driver/render_loop/draw_frame.rs` 拆成 `frame_input`、`scene_stage`、`feature_stage`、`submit_stage` 四个清晰阶段，并统一通过 `prepare/` 准备各功能输入，把四层模块接进 Bevy 的调度体系。

## 3. 新增跨模块依赖时的三条判断标准

以后写新功能，准备加一条 `use crate::...` 之前先问三个问题：

1. **方向有没有指反？** 必须严格顺着 `driver → 业务层（overlay / remote / scene）→ render → common` 往下指；任何反向引用都是结构缺陷。
2. **平级模块有没有互相引用？** 比如 `overlay` 和 `remote` 之间、或 `render/passes/` 两个功能域之间、或 `scene/mechanism/` 两个子目录之间，都不应直接互相 import；确需共享的数据类型或常量，下沉到双方共同依赖的下层。
3. **跨层交互有没有用窄接口？** 尽量不要把整个内部资源裸暴露给上层，而是在消费方或功能控制面旁边定义一个小而明确的输入/输出结构（如 `RenderFeatures`、`SceneResources`、`GapSnapshot`、`OverlayGpu`）。

## 4. 现存可继续收敛的两个小点（低优先级）

下面两处均满足单向无环，不影响正确性，记下来方便将来顺手整理：

- `scene/mechanism/assets/residency/mod.rs` 的 `residency_tick` 依然通过 `run_if` 直接检查 `render` 层的 `MeshPool`、`ImageCache`、`Swapchain`、`LodSettings` 是否存在；同时“主循环写 `GapSnapshot` → `residency_tick` 消费 → `flush_uploads` 排在其后”的三方顺序约定分落在 `driver` 与 `scene` 两边。
- `MAX_LOD_LEVELS` 常量目前住在 `render/resident/tables/instance_table.rs` 并被 `scene` 的 4 个文件引用；如果以后想进一步减少 `scene → render` 的引用面，可以把它下沉到 `common`。

## 5. `render` 要不要再拆成独立 crate？（历史评估，已于 `15.11` 落地升级）

> **更新**：在步骤 13 体量约 7 万行时，下方评估认为暂不急于拆包；随着步骤 14～15 代码涨至 9.3 万行、单包增量编译拖至 22.7 秒，项目已于 `15.11` 顺着既有六层与三层架构正式拆为 9 个粗粒度工作区包（并于 `15.12` 规范更名为 `ash_render_base` / `ash_render_features` / `ash_render_extensions`）。当前现役分包方案、实测提速数据与顶层装配边界见 [工作区分包策略](../工程方法/工作区分包策略.md)。

有人会问：`render/core/` 已经是纯 Vulkan 设备与管线抽象，要不要把它拆成独立的 `src/gfx/` 目录，甚至独立成一个 crate（像 `wgpu-hal` 和 `wgpu` 那样）？当时（步骤 13）的评估结论是暂不拆：

- **内部边界已经很清楚**：`render/core/` 零上层引用，`core ← resident ← passes ← frame` 已经把底层设备抽象和上层渲染逻辑隔开了。
- **只在同 crate 里改目录名字收益太小**：把 `render/core/` 挪成同级目录 `src/gfx/` 并不会增加任何编译器强制约束，反而要把几十处跨层路径重排一遍，得不偿失。
- **独立成 crate 的真正触发条件**：只有当将来出现**第二个独立消费者**（比如另一个渲染后端或离线烘焙工具要单独复用设备层）时，才值得拆 crate 换取编译期硬隔离。
- **将来如果真要拆 crate，留心一处错误类型渗透**：目前 `render/core/device/swapchain/mod.rs` 里的 `acquire_index` 直接返回 `Result<u32, BevyError>`（把 `OUT_OF_DATE` 就地消化成跳过本帧的 Warning；同文件的 `acquire` 和 `rebuild` 仍返回 `common::error::Result`；`render/frame/frame_pool.rs` 的 `wait_for_slot` 也已返回 `common::error::Result<()>`）。将来若要把 `core` 独立成不依赖 Bevy 的 crate，只需把 `acquire_index` 里的 `BevyError` 转换移回上层即可。

## 姊妹篇

- [常驻绘制数据组织](../显存与资源/常驻绘制数据组织.md)——常驻池、对象表与帧槽环的数据流细节
- [indirect 命令环](../命令与提交/indirect%20命令环.md)——GPU 侧如何组装间接绘制命令
