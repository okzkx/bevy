# 窗口链路侦察：WinitPlugin、RawHandleWrapper 与事件进 ECS

我们关掉了 Bevy 自带的 `RenderPlugin`，打算用 `ash` 自己写 Vulkan 渲染器，但仍然把操作系统窗口、消息循环和输入事件交给 Bevy 管。为了把 Vulkan 干净地接进 Bevy 窗口里，动手前必须先摸清三个问题：系统窗口到底是什么时候建出来的？怎么安全拿到原生窗口句柄？窗口事件和每一帧又是怎么进到 Bevy 的 ECS（Entity-Component-System，实体-组件-系统架构）里的？

**拿到窗口句柄根本不需要深入碰 `WinitWindows` 内部：只要创建带 `Window` 组件的实体，`bevy_winit` 就会自动把包含原生句柄的 `RawHandleWrapper` 组件挂到该实体上，我们在 `Startup` 系统里直接用 `Query<&RawHandleWrapper>` 就能取出它来创建 Vulkan 表面。**

## 窗口是什么时候建出来的：事件驱动的两条路径

查看 `crates/bevy_winit/src/lib.rs` 里的 `WinitPlugin::build`，它会做四件事：

1. **提前建好事件循环**：在添加插件时创建 `EventLoop<WinitUserEvent>`（Windows 支持在任意线程运行），同时插入两个资源——`DisplayHandleWrapper`（封装 `OwnedDisplayHandle`，供纯显示侧集成使用）和 `EventLoopProxyWrapper`（供外部线程唤醒事件循环）。
2. **接管 App 主循环**：通过 `set_runner(winit_runner)` 把整个 Bevy 应用的主循环交给 `winit` 驱动。
3. **注册 `Last` 阶段的窗口同步链**：依次挂上 `changed_windows`（把 ECS 里对 `Window` 组件的修改同步回原生窗口）→ `changed_cursor_options` → `despawn_windows`（在 `ExitSystems` 之后）→ `check_keyboard_focus_lost`。
4. **注册新增窗口观察者**：监听 `On<Add, Window>`，一旦有新窗口实体诞生，就通过事件循环代理发送 `WinitUserEvent::WindowAdded`。

这里最容易猜错的一点是：**主窗口并不是在 `PreStartup` 系统里建出来的，而是由 `winit` 事件回调驱动的**，具体分两条入口（见 `crates/bevy_winit/src/state.rs`）：

- **首个窗口**：`winit_runner` 收到启动后的 `resumed` 回调时，直接调用 `create_windows`——这一步发生在任何 ECS 调度（包括 `Startup`）之前。
- **运行中新增的窗口**：程序 spawn 新的带 `Window` 组件的实体 → 触发 `On<Add, Window>` 观察者 → 代理发 `WindowAdded` → `runner` 在 `user_event` 回调里调用 `create_windows`。

`create_windows`（位于 `crates/bevy_winit/src/system.rs`）会扫描所有 `Added<Window>` 实体，逐个完成四步初始化：

- 按 `Window` 和 `CursorOptions` 组件组装 `winit` 窗口属性（注意无障碍框架 AccessKit 的衔接流程：会先把窗口设成不可见创建出来，等无障碍适配器就绪后再调用 `set_visible`；在 Windows 上，`state.rs` 还专门补了一段逻辑，确保全窗口初始不可见时仍会强制跑一轮 `update`）；
- 给实体补上 `CachedWindow` 和 `WinitWindowPressedKeys` 组件；
- 调用 `RawHandleWrapper::new(winit_window)`，成功后直接把 `RawHandleWrapper` 组件插到这个窗口实体上（如果实体带 `RawHandleWrapperHolder` 则同步写入一份）；
- 发出一条 `WindowCreated` 消息。

## 纠偏：`WinitWindows` 已不是 `NonSend` 资源

早期路线笔记里曾按旧版 Bevy 经验写着“从 `NonSend` 资源 `WinitWindows` 里拿 `raw-window-handle`”。实际排查本仓库的 Bevy 源码（`crates/bevy_winit/src/lib.rs`）后发现情况已经变了：

- `WinitWindows` 现在存放在线程局部存储 `thread_local! { static WINIT_WINDOWS: RefCell<WinitWindows> }` 里（源码注释说明这是上游重构完成前的过渡设计）；
- 系统里通过 `WINIT_WINDOWS.with_borrow(...)` 访问，同时用 `NonSendMarker` 限制该系统只在主线程运行。

`WinitWindows` 的核心职责是维护“ECS 实体 ↔ `winit` 原生窗口”的双向映射以及拼装建窗参数。作为 Vulkan 宿主壳，只有在需要做底层窗口动态开关等特殊操作时才用得上它；常规初始化完全不需要碰它。

## 怎么安全拿到原生窗口句柄：`RawHandleWrapper`

打开 `crates/bevy_window/src/raw_handle.rs`，可以看到 `RawHandleWrapper` 的核心字段非常简单：

```rust
pub struct RawHandleWrapper {
    _window: Arc<dyn Any + Send + Sync>, // 持有 winit 窗口引用计数，防止渲染期间窗口被提前释放
    window_handle: RawWindowHandle,      // Windows 上就是 Win32 { hwnd, hinstance }
    display_handle: RawDisplayHandle,
}
```

这里有三个需要留意的设计细节：

- **线程安全约定**：`RawHandleWrapper` 手动实现了 `unsafe impl Send + Sync`，把“只在合法的线程与生命周期上下文中使用句柄”的责任交给了调用方。我们在 Windows 桌面端主线程使用它是安全的。
- **两种取出句柄的方式**：
  1. 调用 `unsafe fn get_handle()` 拿到 `ThreadLockedRawWindowHandleWrapper`，它实现了 `HasWindowHandle` 和 `HasDisplayHandle`，可以直接传给 `ash-window` 的 `create_surface`，整个过程只有 `get_handle()` 一处需要 `unsafe`。
  2. 直接调用 `get_window_handle()` 匹配出 `RawWindowHandle::Win32 { hwnd, hinstance }`，自己调用 `vkCreateWin32SurfaceKHR` 创建窗口表面（注意 `hinstance` 是 `Option`，为空时要用 Windows API 的 `GetModuleHandleW(None)` 兜底）。
- **组件存在与否代表表面是否有效**：在 Android 等移动平台挂起应用时，Bevy 框架会主动把窗口实体上的 `RawHandleWrapper` 移除，用来通知渲染器销毁表面（见 `crates/bevy_winit/src/state.rs`）。在桌面端由我们自己管理 Vulkan 表面，所以必须自己保证 **先销毁 Vulkan 的交换链、表面、设备和实例，再让 `winit` 关闭和销毁系统窗口**，避免留下悬空句柄。

## 窗口事件怎么进 ECS，每一帧怎么被驱动

`winit_runner` 内部通过 `WinitAppRunnerState` 实现 `winit` 的 `ApplicationHandler<WinitUserEvent>`，整条驱动链路分三段：

- **`winit` 回调里不直接跑 ECS 系统**：收到操作系统事件进入 `window_event` 回调后，只做三件轻量的事——用 `WindowId` 在 `WINIT_WINDOWS` 里反查对应的 ECS 实体；把原生事件翻译成 Bevy 的 `WindowEvent` 放进暂存队列（窗口尺寸变化会先经 `react_to_resize` 更新 `Window` 组件）；同时把原始事件存进 `RawWinitWindowEvent`，给需要直接读原生事件的高级场景留出口。
- **`about_to_wait` → `redraw_requested` 才是帧循环心跳**：runner 会按 `WinitSettings.update_mode(focused)`（持续刷新 `Continuous` 或按需刷新 `Reactive`）决定这一拍要不要跑。该跑时调用 `run_app_update()` 也就是 `app.update()`，在帧开头把暂存队列里的消息统一写进 ECS；一帧跑完后，再读出系统里发出的 `RequestRedraw` 或 `WindowCloseRequested`，用来驱动下一轮循环。
- **`exiting` 回调是退出的最后边界**：应用退出走到 `exiting` 时，runner 会清空 `WINIT_WINDOWS` 并调用 `world.clear_all()`。窗口马上就要彻底销毁，所以 **全部 Vulkan 对象的拆除必须抢在 `exiting` 之前完成**。

把一帧从头到尾串起来，执行顺序如下：

```text
winit 原生回调（转换并暂存事件）
  → about_to_wait / redraw_requested
  → app.update()（PreUpdate 写入消息 → Update → PostUpdate → Last 把改动回写给 winit）
  → request_redraw
  → 进入下一轮事件循环
```

这对 `ash_renderer` 的意义非常直接：**我们不需要也不应该自己写 `while` 主循环，而是把渲染系统直接放进 Bevy 的调度里运行。** 窗口改尺寸时读取 `MessageReader<WindowResized>` 触发交换链重建；收到 `AppExit` 时在退出调度阶段抢在 `winit` 清场之前把所有 Vulkan 对象按反序拆干净。

## 宿主壳接线步骤与需要注意的三个风险

在步骤 2 动手搭宿主壳时，接线只需要四步：

1. **组装无内置渲染的 Bevy 骨架**：使用 `DefaultPlugins` 并禁用 Bevy 自带的渲染插件组（具体禁用清单见《[DefaultPlugins 分类](../../1-熟悉Bevy结构/材料/DefaultPlugins分类.md)》）。
2. **创建主窗口实体**：`commands.spawn((Window::default(), PrimaryWindow))`（使用 `DefaultPlugins` 时 `WindowPlugin` 也会自动创建主窗口）。
3. **在 `Startup` 里初始化 Vulkan**：此时 `winit` 的 `resumed` 已经跑完，主窗口实体上必然已有 `RawHandleWrapper`；用 `Query<&RawHandleWrapper, With<PrimaryWindow>>` 取出窗口句柄，一路在主线程建完 `Entry` → `Instance` → `Surface` → `Device` → `Swapchain`。
4. **接入每帧绘制、缩放与退出拆除**：每帧执行取图、渲染、上屏；监听 `WindowResized` 处理窗口缩放；监听 `AppExit` 按安全顺序销毁全部 Vulkan 对象。

动手时要提前盯紧三个容易踩的坑：

- **`hinstance` 可能为空**：Win32 原生句柄里的 `hinstance` 是 `Option`，建 Vulkan 表面时如果拿到 `None`，要用 `GetModuleHandleW(None)` 补上当前进程模块句柄。
- **退出拆除顺序不能慢半拍**：如果让 `winit` 的 `exiting` 回调先销毁了窗口，再去销毁 `Surface` 和 `Device` 就会崩；必须先在退出系统里等显卡空闲并反序拆掉全部 Vulkan 资源。
- **缩放当帧报 `ERROR_OUT_OF_DATE` 很正常**：窗口尺寸刚变时 `acquire` 经常会返回过时错误，这是正常的控制流分支，重建交换链并跳过这一帧即可，不要当成崩溃处理。

## 历史背景与现行工程对照

本文是步骤 2 动工前对 Bevy 窗口子系统的源码摸底。随着后续渲染器演进，实际接线方式在以下几处做了进一步打磨：

- **帧绘制改到 `Last` 阶段**：现行工程把 `draw_frame` 放在 `Last`（排在资产上传 `flush_uploads` 之后），退出拆除 `teardown_vulkan` 挂在 `Last` 的 `OnAppExitSystems` 中统一按依赖反序清理。
- **最小化 `(0, 0)` 的 fork 内修复**：为了让窗口最小化时不覆盖 `Window` 组件的有效分辨率、避免触发意外自动还原，我们在本仓库 fork 的 `crates/bevy_winit/src/state.rs` 里补了一处零尺寸过滤，详见《[窗口闸门：最小化死锁与 resize 卡顿的实测与修复](窗口闸门：最小化死锁与resize卡顿的实测与修复.md)》。
- 最新启动装配、初始化链与退出拆除清单，请直接查阅《[代码阅读路线：地基](../../../docs/阅读路线/地基.md)》和《[交换链与呈现](../../../docs/笔记/同步与队列/交换链与呈现.md)》。
