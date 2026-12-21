# 代码结构整理：scene 按职责拆分与 src 目录分层

3.1.3 完成后，单个 `scene.rs` 文件已经涨到 381 行，里面同时塞了材质对接、模型进场、相机、灯光和公共小工具；与此同时，`src/` 顶层平铺着 9 个文件，Vulkan 底层代码和 Bevy 业务代码混在一起，光看目录根本看不出分层。接下来 3.1.4 的场景采集和 3.2 的显存上传还要继续往上加代码。**这次整理按“一个文件只管一类事”的原则，把 `scene.rs` 拆成五个独立子模块，并把 Vulkan 资源统一归拢进 `vulkan/` 目录，同时通过重导出保持 `main.rs` 零改动。**

> 说明：本文记录步骤 3.1 末期（3.1.3 之后、3.1.4 之前）的代码分层整理。后续经过步骤 3.6 与步骤 13 重构，现行目录已演进为 `src/driver/`、`src/render/`、`src/scene/` 等模块，最新结构请看《[代码阅读路线](../../../docs/阅读路线/README.md)》。

## 一、整理后的 `src/` 分层地图

重构完成后，整个源码目录的层级一目了然：

| 层级 | 文件路径 | 核心职责 |
|---|---|---|
| 统筹层 | `main.rs` | 插件装配（保持冻结，本次零改动） |
| 统筹层 | `lib.rs` | 模块目录总览与分层声明 |
| 编排层 | `host.rs` | 宿主桥：初始化、帧绘制、退出清理三系统与禁渲染补位（仍保持单文件，不拆断生命周期主线） |
| Vulkan 资源层 | `vulkan/context.rs` | 进程级对象：`Entry` / `Instance` / `Surface` / `Device` / `Queue`（原 `vulkan.rs`） |
| Vulkan 资源层 | `vulkan/swapchain.rs` | 窗口缩放级对象：交换链与图像视图，支持重复安全重建 |
| Vulkan 资源层 | `vulkan/frames.rs` | 帧级对象：命令缓冲、成对信号量与 fence（栅栏，CPU 等待 GPU 完成的通知原语）轮转 |
| ECS 数据层 | `scene/material_hook.rs` | 材质对接（3.1.1）：注册容器、三钩子回调与自检 |
| ECS 数据层 | `scene/world_asset.rs` | 模型进场（3.1.2）：加载 FlightHelmet 并统计到货 |
| ECS 数据层 | `scene/camera.rs` | 相机组（3.1.3）：创建相机三件套、宽高比修正与就位检查 |
| ECS 数据层 | `scene/lights.rs` | 灯光组（3.1.3）：创建方向光与检查全局环境光 |
| ECS 数据层 | `scene/util.rs` | `scene/` 内部共用的小工具函数（如 `fmt_vec3`） |
| 基础设施 | `error.rs` / `syntax.rs` | 类型化错误定义与内部辅助语法 |

`scene/mod.rs` 和 `vulkan/mod.rs` 两个入口文件都刻意保持极简，只做两件事：

- **登记元素组清单**：在 `SceneEntryPlugin` 里，每类场景元素占清晰的一行（一个元素组 = 创建系统 + 就位检查系统 + 专属修正系统）。以后想增减场景里的对象，只要在清单里增删对应行就行。
- **统一对外重导出**：内部子模块保持私有，对外通过 `pub use` 暴露核心类型（如 `AshMaterialHookPlugin`、`SceneEntryPlugin`、`Context` 等）。这样一来，`main.rs` 里的导入路径一行都不用改。

对外可见的类型路径全部维持原样，唯一发生变化的是运行日志里的模块路径前缀：

- 场景侧从笼统的 `ash_renderer::scene` 细化为 `ash_renderer::scene::material_hook`、`world_asset`、`camera`、`lights`；
- Vulkan 侧从顶层的 `ash_renderer::vulkan / swapchain / frames` 统一归入 `ash_renderer::vulkan::context / swapchain / frames`。

早期施工文档里贴出的日志是当时运行的真实记录，无需回头修改。

## 二、具体迁移内容

| 改动类型 | 具体内容 |
|---|---|
| 新增 `scene/` 五个子模块 | 拆出 `material_hook`、`world_asset`、`camera`、`lights`、`util` 五个文件，正文代码原样迁入，只调整跨模块注释和 `pub(super)` 可见性 |
| 彻底解耦相机与灯光 | 把之前“相机和灯光合在一个生成函数里”的过渡写法一并拆开，变成独立的 `spawn_camera` 和 `spawn_lights`，两组之间完全没有依赖 |
| 新增 `vulkan/` 目录 | 原 `vulkan.rs` 改名为 `vulkan/context.rs`，`swapchain.rs` 和 `frames.rs` 移入 `vulkan/`，由 `vulkan/mod.rs` 统一重导出，外部仍用 `crate::vulkan::*` 访问 |
| 更新 `host.rs` 与 `lib.rs` | `host.rs` 统一通过 `crate::vulkan::{...}` 导入；`lib.rs` 撤掉顶层的 `pub mod frames` 和 `pub mod swapchain`，改为分层总览 |
| 删除旧 `scene.rs` | 内容已完整迁入 `scene/` 对应子模块 |

## 三、给后续开发的目录约定

配合《[代码结构整理：main 只做统筹（宿主桥分家）](代码结构整理：main只做统筹（宿主桥分家）.md)》定下的规则，后续开发继续沿用三条边界：

1. **ECS 取数模块按子模块追加**：3.1.4 的场景采集直接新增 `scene/collect.rs`，在 `scene/mod.rs` 清单里挂一行即可，不再把所有逻辑堆回同一个大文件。
2. **Vulkan 新模块按生命周期放入 `vulkan/`**：3.2 的显存缓冲池、3.3 的描述符表、3.4 的图形管线各自建子模块并在 `mod.rs` 重导出，`host.rs` 只增加编排调用。
3. **坚持一文件一职责**：只要某个文件长出了第二种不相关的职责就及时拆分——早期拆分的成本很低，拖到后面再去拆的心智负担会高得多。

## 四、重构后的验证结果

这次整理实现了 `scene.rs` 完全清退、`main.rs` 零改动、`host.rs` 保持单文件，且运行行为零回退：

- 运行 `cargo clippy -p ash_renderer --all-targets -- -D warnings` 全部通过（拆分后顺手把三个内部“报一次就停止”的状态结构体可见性提升为 `pub(super)`，消除了 4 处 `private_interfaces` 提示）。
- Debug 模式实跑 10 秒，全程零 `WARN`、零 `panic`、零 Vulkan 报错，关键数值与 3.1.3 阶段完全一致（相机朝向误差 `0.0000°`、宽高比 `1.7778`、6 个模型子网格全部带材质、`Image` 容器共 17 张）：

```text
INFO ash_renderer::host: 宿主壳启动:渲染族 8 插件已禁用,无 RenderApp / 无 wgpu 初始化
INFO ash_renderer::scene::material_hook: 材质缝自检:Assets<StandardMaterial> 已注册;GltfExtensionHandlers 挂载 1 个 handler(期望 1 = AshMaterialHook)
INFO ash_renderer::scene::lights: 灯光进场:方向光 20000 lx(FULL_DAYLIGHT)沿实体 forward;环境光用 GlobalAmbientLight 默认(LightPlugin 预插,不 spawn 实体)
INFO ash_renderer::scene::camera: 相机进场:Camera+Projection+Transform @ (0.70, 0.70, 1.00) 看向 (0.00, 0.30, 0.00)(官方示例取景,宽高比按主窗口)
INFO ash_renderer::scene::world_asset: 场景进场:已请求 models/FlightHelmet/FlightHelmet.gltf#Scene0,实体树待依赖就绪后异步展开
INFO ash_renderer::vulkan::context: Vulkan 进程级上下文就绪: API v1.3.289  设备 NVIDIA GeForce RTX 2060 (DISCRETE_GPU)  队列族 0
INFO ash_renderer::swapchain: swapchain 就绪: 1600x900,3 images,B8G8R8A8_UNORM
INFO ash_renderer::vulkan::frames: 帧资源就绪:2 组在飞(命令缓冲 + 双信号量 + fence)
INFO ash_renderer::host: Vulkan 全链就绪:Context + Swapchain + 2 帧在飞;清屏循环自下一 Update 起
INFO ash_renderer::scene::camera: 相机就位:1 台 @ (0.70, 0.70, 1.00) 前向 (-0.54, -0.31, -0.78) 与位置→注视点夹角 0.0000°(looking_at 语义),宽高比 1.7778
INFO ash_renderer::scene::lights: 灯光就位:方向光 1 盏沿前向 (0.40, -0.45, -0.79);环境光 GlobalAmbientLight 亮度 80(LightPlugin 预插默认,相机组件 AmbientLight 可覆盖)
INFO ash_renderer::scene::world_asset: 场景进场到货:primitive 实体 6(期望 6),带 MeshMaterial3d 6/6(期望 6/6);容器——Mesh 6(期望 6)、StandardMaterial 6(期望 6 = 每材质一份,兜底 DefaultMaterial 无人持柄不驻留)、Image 17(期望 17 = 内置 2 + 文件 15)
```
