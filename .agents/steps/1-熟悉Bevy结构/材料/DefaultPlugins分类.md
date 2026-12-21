# DefaultPlugins 分类清单

要把 Bevy 当作宿主壳、只保留窗口和 ECS 数据层而不启用官方 wgpu 渲染器，第一步就得把 `DefaultPlugins` 里的全部 34 个插件盘点清楚：关掉 `RenderPlugin` 后，还有哪些渲染插件必须一起禁用？网格、相机、灯光、贴图这些看起来和渲染有关的插件能不能安全留下来？这篇文章按“留窗口、禁官方渲染、忽略 UI/音频/拾取”的边界，把所有插件逐个归类。

**核心判断：Bevy 0.19 已经把绝大多数数据模块（网格、相机、灯光、贴图、场景、glTF）和 `bevy_render` 彻底解耦，禁掉渲染族插件后宿主侧数据依然完整可用；不过 `PbrPlugin` 在无 `RenderApp` 时会因无条件加载内置着色器而报错，实测也必须一并禁用。**

## 整体发现：数据模块与渲染模块已经彻底拆开

逐个检查 `crates/bevy_internal/src/default_plugins.rs` 涉及的 `Cargo.toml` 依赖后，会发现一个非常友好的现状：

- `bevy_image`、`bevy_mesh`、`bevy_camera`、`bevy_light`、`bevy_text`、`bevy_ui`、`bevy_scene`、`bevy_animation`、`bevy_gltf`、`bevy_sprite`、`bevy_state`、`bevy_window` **全部零依赖 `bevy_render`**。
- 这意味着 `MeshPlugin`、`CameraPlugin`、`LightPlugin`、`ImagePlugin` 虽然名字听起来像渲染，但它们实际只管主世界里的数据组件和资产，不碰 GPU，可以直接保留在宿主壳里。

需要特别说明一个实测踩坑项——**`PbrPlugin`**：

- 只看它的部分初始化代码时，里面很多地方都写了 `if let Some(render_app) = app.get_sub_app_mut(RenderApp)`，初看以为没有 `RenderApp` 时会安静跳过渲染部分、只在主世界注册 `Assets<StandardMaterial>`。
- 但在 Bevy 0.20.0-dev 实际搭宿主壳验证时发现，它的 `build` 里还有无条件执行的 `load_shader_library!` 宏调用；只要 `RenderPlugin` 被禁、没有渲染侧着色器环境，启动时必然触发 panic。
- 因此 **`PbrPlugin` 最终移入了禁用名单**（实测过程见 [2-宿主壳搭建记录](../../2-宿主壳/2-宿主壳搭建记录.md)）。好在 `GltfPlugin` 自己就能产出渲染无关的 `GltfMaterial` 资产，不需要靠 `PbrPlugin`。

## 渲染族插件：必须禁用（9 个）

下面这 9 个插件全部属于官方渲染管线体系，搭自研渲染器宿主壳时需要统一禁掉：

| 插件 | 来源 crate | 作用 | 说明 |
|---|---|---|---|
| `RenderPlugin` | `bevy_render` | 创建 `RenderApp` 并初始化 wgpu 设备 | 最核心的禁用目标 |
| `PipelinedRenderingPlugin` | `bevy_render::pipelined_rendering` | 开启独立渲染线程流水线 | 默认多线程特性下启用 |
| `CorePipelinePlugin` | `bevy_core_pipeline` | 2D / 3D 核心渲染管线图 | 依赖官方渲染器 |
| `PbrPlugin` | `bevy_pbr` | PBR 材质与 3D 渲染管线 | 实测补入禁用：无 `RenderApp` 时 `load_shader_library!` 必报 panic |
| `PostProcessPlugin` | `bevy_post_process` | 泛光、色调映射等后处理 | 依赖官方渲染器 |
| `AntiAliasPlugin` | `bevy_anti_alias` | 抗锯齿管线 | 依赖官方渲染器 |
| `SpriteRenderPlugin` | `bevy_sprite_render` | 2D 精灵渲染 | 仅禁渲染，`bevy_sprite` 数据插件本身无渲染依赖 |
| `UiRenderPlugin` | `bevy_ui_render` | UI 渲染 | 仅禁渲染，`bevy_ui` 布局本身无渲染耦合 |
| `GizmoRenderPlugin` | `bevy_gizmos_render` | 调试线框渲染 | 依赖官方渲染器 |

另外还有两个条件编译的渲染插件：`DlssInitPlugin`（需开启 `dlss` 特性）和 `RenderDebugOverlayPlugin`（需开启 `bevy_dev_tools` 特性）。在默认特性下它们本来就不会编进来，不需要额外处理。

## 宿主族插件：需要保留

这些插件构成了我们所需的窗口、输入、资产加载、场景与 3D 数据底座：

| 分组 | 包含插件 | 作用说明 |
|---|---|---|
| 基础设施 | `PanicHandlerPlugin`、`TaskPoolPlugin`、`LogPlugin`、`FrameCountPlugin`、`TimePlugin`、`DiagnosticsPlugin`、`TerminalCtrlCHandlerPlugin` | 崩溃钩子、线程池（后台任务和上传也能复用）、日志、帧计数、时间、性能诊断、Ctrl+C 退出处理 |
| 窗口 | `WindowPlugin`、`WinitPlugin`、`AccessibilityPlugin` | 窗口管理与操作系统事件循环（留窗口方案的根基） |
| 输入 | `InputPlugin`、`InputFocusPlugin`、`InputDispatchPlugin` | 键鼠输入状态与焦点分发 |
| 资产 | `AssetPlugin`、`GltfPlugin`、`WebAssetPlugin` | 资产系统核心与 glTF 加载（`WebAssetPlugin` 仅在启用 http/https 特性时生效） |
| 场景 | `ScenePlugin`、`WorldSerializationPlugin` | BSN 场景和 `WorldAsset` 序列化场景实例化 |
| 数据组件 | `TransformPlugin`、`MeshPlugin`、`CameraPlugin`、`LightPlugin`、`ImagePlugin` | 变换层级传播、网格、相机、灯光、贴图——全部零依赖 `bevy_render` |
| 动画与状态 | `AnimationPlugin`、`StatesPlugin` | CPU 侧动画与状态机 |
| 条件性循环 | `ScheduleRunnerPlugin` | 带条件编译开关：仅在**未启用 `bevy_window`** 时才会加入；因为我们保留了窗口，它会自动缺席 |

## 无关族插件：非当前目标，可按需禁用

下面这些插件同样不依赖 `bevy_render`，留着基本不会报错，但如果项目暂时用不到，一并禁用可以减少不必要的初始化和每帧开销：

- **音频与手柄**：`AudioPlugin`、`GilrsPlugin`
- **文本与 UI**：`TextPlugin`（文本光栅化）、`UiPlugin`（2D 布局）、`UiWidgetsPlugins`（嵌套插件组）、`ClipboardPlugin`
- **2D 与调试辅助**：`DefaultPickingPlugins`（嵌套插件组）、`SpritePlugin`（2D 数据）、`GizmoPlugin`（线框数据存储）

## 读 `DefaultPlugins` 源码时的两个宏细节

翻看 `crates/bevy_internal/src/default_plugins.rs` 清单时，有两处写法看起来有点特别，顺手记一下原理（宏展开机制详见 [Plugin 与 PluginGroup 机制](Plugin与PluginGroup机制.md)）：

- **清单最后一条 `:IgnoreAmbiguitiesPlugin`**：前面没有模块路径、直接以单冒号开头。因为 `plugin_group!` 宏允许路径段出现零次，表示使用当前作用域里可见的类型；这个隐藏插件负责放在最后，帮内置系统压制已知的无害顺序歧义。
- **带 `#[plugin_group]` 标记的条目**：例如 `UiWidgetsPlugins` 和 `DefaultPickingPlugins`，它们本身也是插件组，宏会走 `add_group` 分支实现“插件组里套插件组”。

## 禁用操作的小提醒

通过 `DefaultPlugins.build().disable::<T>()` 禁用插件时，底层是按插件的 `TypeId`（类型唯一标识）做标记，**和调用 `.disable::<T>()` 的先后顺序无关**。如果将来开启了新的 Cargo 特性导致别的渲染相关插件被带进来并报 panic，按报错信息直接补上一条 `.disable::<对应插件>()` 即可。

## 相关阅读

- [Plugin 与 PluginGroup 机制](Plugin与PluginGroup机制.md)
- [SubApp 机制与取舍](SubApp机制与取舍.md)
- [glTF 加载链路：从磁盘到 Mesh3d](glTF加载链路：从磁盘到Mesh3d.md)
- [2-宿主壳搭建记录](../../2-宿主壳/2-宿主壳搭建记录.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
