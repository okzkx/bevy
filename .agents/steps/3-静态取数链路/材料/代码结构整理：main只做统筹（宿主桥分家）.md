# 代码结构整理：main 只做统筹，宿主桥单独分家

步骤 3.1.1 完成后，`main.rs` 已经膨胀到了 230 行——Vulkan 初始化、75 行的帧循环编排、退出清理和清屏颜色全堆在里面。接下来还要往帧循环里继续加缓冲上传（3.2）、描述符（3.3）和图形管线（3.4），如果还把底层代码塞在 `main.rs` 里，文件很快就会乱成一团。**这次整理确立了一条简单明确的规则：`main.rs` 只负责拼装插件清单、不碰任何底层 Vulkan 调用，把渲染器的启动、帧循环和退出编排整体迁进独立的宿主桥模块 `host.rs`。**

> 说明：本文记录步骤 3 初期（3.1.1 之后、3.2 之前）的模块拆分思路。经过步骤 3.6 和步骤 13 重构后，当年的 `host.rs` 和 `vulkan` 等模块已进一步拆进 `src/driver/` 与 `src/render/`，现行代码目录请看《[代码阅读路线](../../../docs/阅读路线/README.md)》。

## 一、拆分后的四层职责

整理完成后，代码按职责清晰分成四层，各管各的事：

| 层级 | 对应文件 | 核心职责 | `main.rs` 能看到什么 |
|---|---|---|---|
| 统筹层 | `main.rs`（约 50 行） | 声明禁用的渲染插件清单（含连带禁用 `PbrPlugin` 的说明注释）、调用 `add_plugins` 和 `run()`，并保留 `-> AppExit` 退出码约定 | 只认识 `AshMaterialHookPlugin` 和 `AshHostPlugin` 两个插件类型，零 Vulkan 符号导入 |
| 宿主桥（编排层） | `host.rs`（`AshHostPlugin`） | 把三个系统注册进 Bevy 调度：`Startup` 阶段的 `init_vulkan`、`Update` 阶段带 `resource_exists` 守卫的 `draw_frame`、`Last` 阶段挂在退出序列上的 `teardown_vulkan`；补齐被禁渲染插件漏掉的 `CompressedImageFormatSupport` 资源并输出启动信息 | 仅暴露 `AshHostPlugin` |
| Vulkan 资源层 | `vulkan` / `swapchain` / `frames` | 分别管理进程级设备、窗口缩放级交换链、每帧轮转资源；本次整理原封不动 | 不直接暴露给 `main.rs` |
| ECS 数据层 | `scene` | 负责材质对接与场景采集，不含任何 Vulkan 代码，插件内部自给自足 | 仅暴露 `AshMaterialHookPlugin` |

这里特意把初始化、每帧绘制和退出清理三个系统保留在同一个 `host.rs` 文件里，而没有拆成三个文件。因为 Vulkan 资源的创建顺序和退出时的反序销毁是一条完整的生命周期主线，拆开以后读代码得在三个文件间来回跳，反而容易漏掉销毁顺序。同时，编排层自己不持有底层 Vulkan 状态，具体命令录制留在 `frames.rs`，交换链重建留在 `swapchain.rs`，`host.rs` 只负责把它们串起来，并处理错误分流。

## 二、具体迁移清单

这次重构全程保持外部行为不变，`draw_frame` 的编排方式和函数名也原样保留，不破坏已有接口约定：

| 改动类型 | 具体内容 |
|---|---|
| 新增 `host.rs` | 把 `init_vulkan`、`try_init_vulkan`、`draw_frame`、`clear_color`、`teardown_vulkan`、`announce` 从 `main.rs` 原样迁入并设为私有，模块对外只暴露 `AshHostPlugin`；原本写在文件头的两级错误分流说明注释一并迁入 |
| 迁入运行期补位 | 把 `CompressedImageFormatSupport(NONE)` 的资源插入从 `main.rs` 移入 `AshHostPlugin::build`——这是禁用官方渲染插件后的运行期补位职责，理应归宿主桥管 |
| 调整 `scene.rs` | 把 `report_material_seam` 的注册放进 `AshMaterialHookPlugin::build`，让 `scene` 模块完全自洽，`main.rs` 不再直接引用它的内部函数 |
| 更新 `lib.rs` | 挂载 `pub mod host`，在模块分层清单里补上宿主桥说明 |
| 精简 `main.rs` | 删除上述底层函数与所有 `vulkan`/`swapchain`/`frames`/`error`/`syntax` 导入；但禁用插件清单和注释留在 `main.rs`，因为“启用哪些插件、禁用哪些插件”属于应用顶层统筹决策 |

## 三、给后续 3.2 到 3.5 定下的边界

把 `main.rs` 清干净之后，后续继续往里加功能就有了明确的落脚点：

1. **新功能照 `scene` 的模式做成自洽插件**：比如 3.2 的显存缓冲管理、3.3 的描述符模块，都各自对外提供插件（或初始化函数）和资源类型，通过插件挂进调度，`main.rs` 不再新增底层导入。
2. **帧循环扩展只改两处**：流程步骤的增减写在 `host.rs` 的 `draw_frame` 里，具体 GPU 命令的录制扩展写在 `frames.rs` 里（从清屏录制演进到完整帧录制）。
3. **`main.rs` 从此冻结**：以后只允许增删 `add_plugins` 这类顶层装配代码，不允许再把具体业务逻辑写进 `main.rs`。

## 四、重构后的检查结果

拆分完成后，静态检查和实际运行都确认没有引入任何回退：

- `main.rs` 已彻底清除所有 Vulkan 相关导入，只看见两个自研插件类型，`draw_frame` 命名与编排接口保持不变。
- 运行 `cargo clippy -p ash_renderer --all-targets -- -D warnings` 全部通过（顺手修正了 1 处新注释的 `doc_lazy_continuation` 提示）。
- 实跑验证启动链、清屏循环和关闭窗口（`WM_CLOSE`）优雅退出全部正常，启动日志中的模块路径也已同步切换为新结构：

```text
INFO ash_renderer::host: 宿主壳启动:渲染族 8 插件已禁用,无 RenderApp / 无 wgpu 初始化
INFO ash_renderer::scene: 材质缝自检:Assets<StandardMaterial> 已注册;GltfExtensionHandlers 挂载 1 个 handler
INFO ash_renderer::vulkan: Vulkan 进程级上下文就绪: API v1.3.289  设备 NVIDIA GeForce RTX 2060 (DISCRETE_GPU) 队列族 0
INFO ash_renderer::swapchain: swapchain 就绪: 1600x900,3 images,B8G8R8A8_UNORM
INFO ash_renderer::frames: 帧资源就绪:2 组在飞(命令缓冲 + 双信号量 + fence)
INFO ash_renderer::host: Vulkan 全链就绪:Context + Swapchain + 2 帧在飞;清屏循环自下一 Update 起
```

关闭窗口时的退出链路复测同样按预期执行：`bevy_window: No windows are open, exiting` → `ash_renderer::host: 退出拆除完成:Vulkan 资源已按帧级→resize级→进程级反序移除` → `Closing window` → 进程正常退出。
