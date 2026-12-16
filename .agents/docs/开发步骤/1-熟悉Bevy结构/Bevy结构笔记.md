# Bevy 结构笔记：App、SubApp、Schedule 与 World

刚接触 Bevy 源码时（比如跑完最简单的 `examples/hello_world.rs`），最先碰到的就是 `App`、`SubApp`、`Schedule`、`World` 这四个核心概念。这篇文章按“谁包含谁 → 各自负责什么 → 一帧是怎么跑起来的”的顺序把它们串清楚，并顺手给出和 Unity 的直觉对照。

**核心判断：`App` 只是一层负责装配插件和启动主循环的外壳，真正存放所有游戏数据的是 `World`，决定逻辑何时按什么顺序运行的是存放在 `World` 里的 `Schedule`，而 `SubApp` 则是自带独立 `World` 和独立调度的一套独立运行单元。**

## 四个核心概念谁包含谁

![Bevy ECS 数据结构与一帧调度节拍](_assets/bevy-ecs-schedule-loop.png)

先把整体嵌套关系画清楚，后面再逐个拆开看：

```text
App（外壳：负责组装插件、管理生命周期）
├─ runner: RunnerFn ──────────── 外部循环：决定谁来一遍遍调用 update()
│                                （如 run_once / WinitPlugin / ScheduleRunnerPlugin）
└─ sub_apps: SubApps
   ├─ main: SubApp ───────────── 主应用，你的游戏逻辑和场景数据都在这里
   │  └─ world: World ────────── 数据总仓库
   │     ├─ 实体 + 组件
   │     ├─ 资源（Resource，全局单例）
   │     └─ Schedules 资源 ───── 所有调度表本身也作为资源存在 World 里
   │        └─ Main 调度 ─────── 总调度，按 MainScheduleOrder 依次执行各个子调度
   └─ sub_apps: HashMap<标签, SubApp> ── 辅助子应用，例如官方渲染器用的 RenderApp
      （每个 SubApp 都自带独立的 World 和 extract 数据提取函数）
```

可以把这四个词先记成四句白话：

- **`App`（应用）**：外壳与装配台，不存业务数据，只管加载插件和把控制权交给主循环。
- **`SubApp`（子应用）**：自带一个 `World` 和一套调度的“半个引擎”。
- **`World`（世界）**：存放全部数据的总仓库。
- **`Schedule`（调度表）**：存在 `World` 里的执行计划，规定哪些系统什么时候跑、能不能并行跑。

## World：只管存数据的总仓库

`World` 是 Bevy 里唯一的数据容器，深入解剖可看 [数据层全景：World、Entity、Resource 与 Asset](材料/数据层全景：World、Entity、Resource与Asset.md)。它里面主要装三类东西：

- **实体（Entity）与组件（Component）**：ECS（实体组件系统）的数据本体，实体是编号，组件是挂在实体上的具体数据。
- **资源（Resource）**：全游戏只有一份的全局单例数据，比如时间 `Time`、网格仓库 `Assets<Mesh>`。
- **调度器集合 `Schedules`**：很多人容易忽略，调度器本身也是作为一个 `Resource` 存在 `World` 里的（`SubApp::default()` 初始化时会调用 `world.init_resource::<Schedules>()`）。

`World` 本身是**被动**的，它不会自己驱动任何逻辑。我们感觉“游戏世界在运转”，其实是挂在它上面的 `Schedule` 正在一帧帧读写它里面的数据。

拿 Unity 来类比，`World` 大致等于“所有已加载场景的对象仓库 + 全部全局单例”合并后的大容器。Bevy 没有 Unity 那种“多个场景对象叠加管理”的特殊概念，加载一个 glTF 或 BSN 场景，本质上就是往同一个 `World` 里批量生成一批实体。

## Schedule：装在 World 里的执行计划

`Schedule` 是一张带标签的执行计划表，里面装着一批系统（`System`，也就是读写数据的普通函数）和它们的先后顺序规则。写下 `app.add_systems(Update, foo)`，意思就是把函数 `foo` 注册进标签为 `Update` 的那张调度表里。

### 主循环的默认阶段顺序

`App::default()` 会把主 `SubApp` 的默认调度设为 `Main`。每帧调用 `SubApp::update()` 时，实际执行的就是 `Main` 这张总调度表。

`Main` 自己不直接装业务系统，而是读取 `MainScheduleOrder` 资源，按顺序依次调用各个子调度表。在 Bevy 0.19.1 默认配置下，顺序如下：

```text
启动阶段（仅第 1 帧跑一次）：
PreStartup → Startup → PostStartup

每帧循环阶段：
First → PreUpdate → RunFixedMainLoop → Update → SpawnScene → PostUpdate → Last
```

几个容易踩坑的阶段值得特别留意：

- **`First`**：做每帧最基础的维护，例如更新双缓冲消息队列的 `message_update_system` 就挂在这里。
- **`RunFixedMainLoop`**：固定时间步循环的外壳，内部按固定频率执行 `FixedMain`，用来跑物理等需要稳定步长的逻辑。
- **`SpawnScene`**：排在 `Update` 之后、`PostUpdate` 之前。排队等待的 glTF 或 BSN 场景会在这一步真正把实体生成进 `World`，这也解释了为什么调用生成场景后，当帧 `Update` 里还查不到新实体。
- **插件可以动态插队**：任何插件都能用 `insert_after` 或 `insert_before` 往顺序表里加新阶段。例如 `StateTransitions` 并不在默认列表里，而是 `bevy_state` 插件自己插到 `PreUpdate` 后面的。

### 同阶段内自动多线程并行

在同一个 `Schedule` 内部，只要两个系统访问的数据没有冲突，执行器就会自动把它们放进多线程并行跑。是否冲突完全看函数参数签名，例如两个系统同时只读 `Query<&Transform>` 可以并行，但一个读 `&Transform`、另一个写 `&mut Transform` 就不能同时跑。

如果你需要明确先后顺序，可以加链式约束，比如 `.after(bevy_transform::TransformSystems::Propagate)`（在 0.20.0-dev 里该枚举唯一变体叫 `Propagate`，早期版本曾叫 `TransformPropagate`）。

拿 Unity 类比，`Schedule` 就像 PlayerLoop 里的 `Update`、`LateUpdate` 等阶段划分；区别在于 Bevy 的阶段是可插拔的数据结构，而且同一阶段内部默认自动并行。

## App：插件装配台与主循环入口

`App` 结构体本身小得出奇，总共只有三个字段：`sub_apps`、`runner`（驱动循环的函数）和 `fallback_error_handler`（兜底错误处理器）。它自己不存任何游戏数据。

平时调用的 `add_plugins()` 做的事情很直接：依次执行每个插件的 `Plugin::build(app)`，让插件自己往 `World` 里放资源、往 `Schedules` 里加系统，或者注册新的 `SubApp`。关于插件展开细节可看 [Plugin 与 PluginGroup 机制](材料/Plugin与PluginGroup机制.md)。

调用 `app.run()` 时，控制权就交给了 `runner`，由 `runner` 决定“什么时候、按什么频率调用 `app.update()`”：

- **`App::empty()` 默认的 `runner` 是 `run_once`**：只跑一帧就立刻退出。
- **为什么 `examples/hello_world.rs` 打印一行字就结束了**：因为它总共就 6 行，根本没加 `DefaultPlugins`，用的是默认的 `run_once`。平时我们看到 Bevy 程序一直开着窗口在跑，是因为 `DefaultPlugins` 里的 `WinitPlugin` 把 `runner` 换成了操作系统的窗口事件循环（每次收到窗口重绘事件就调一次 `app.update()`）。
- **无窗口程序怎么持续运行**：可以显式加上 `ScheduleRunnerPlugin::run_loop(Duration::from_secs_f64(1.0 / 60.0))` 来按固定间隔驱动循环（官方示例见 `examples/app/headless.rs`）。

还有一个很有意思的细节：`DefaultPlugins` 清单里其实也写了 `ScheduleRunnerPlugin`，只是带了条件编译开关 `#[custom(cfg(not(feature = "bevy_window")))]`，所以不同构建下生效的 `runner` 不一样：

| 构建方式 | 实际生效的 runner | 运行特点 |
|---|---|---|
| 桌面带窗口（默认） | `WinitPlugin` 提供的窗口事件循环 | `ScheduleRunnerPlugin` 被编译条件剔除；操作系统消息泵（`EventLoop::run_app`）在事件回调里触发 `app.update()` |
| 无窗口（禁用 `bevy_window`） | `ScheduleRunnerPlugin` | 默认模式是 `RunMode::Loop { wait: None }`，会全速空转不休眠；需要自己配 `run_loop(Duration)` 控制帧间隔 |
| 裸 `App`（不加插件） | `run_once` | 跑完一帧直接退出（如 `hello_world`） |

`set_runner` 遵循“后来者覆盖前者”的规则。在 `ScheduleRunnerPlugin` 的循环体里，每轮就做三件事：调用 `app.update()` → 检查是否收到退出信号 `should_exit` → 如果设了间隔就 `sleep` 补足剩余时间；而在第一轮循环开始前，它会先替 `App` 跑完插件生命周期的后两段 `finish()` 和 `cleanup()`。

回头看一遍 `hello_world` 的三行核心代码，每一行现在都很透明了：

```rust
App::new()                                    // 建 main SubApp、World 和 Main 总调度
    .add_systems(Update, hello_world_system)  // 把函数放进 Update 子调度表
    .run();                                   // 交给默认 runner（run_once）：finish → cleanup → update() 跑 1 次 → 退出
```

## SubApp：自带独立 World 的第二套运行环境

如果说 `App` 是整栋外壳，那 `SubApp` 就是里面相对独立的一套小引擎。它最关键的字段只有三个：

| 字段 | 作用 |
|---|---|
| `world: World` | 自己独立的数据世界 |
| `update_schedule` | 每帧默认执行哪张调度表 |
| `extract: Option<ExtractFn>` | 双 World 数据拷贝通道：同时拿到主 `World` 和副 `World` 的可变引用，把主世界数据提取给副世界 |

每帧 `SubApps::update()` 会先跑完 `main`，再挨个处理其他子应用：先调 `extract` 从主 `World` 拷出需要的快照，再跑子应用自己的 `update_schedule`。

官方渲染器 `RenderApp` 其实就是 `bevy_render` 注册的一个 `SubApp`：主世界更新游戏逻辑，渲染世界通过 `extract` 拷出快照并提交渲染。而在我们的自研渲染器项目里，禁掉 `RenderPlugin` 后，`RenderApp` 根本不会被创建，整个进程里只剩 `main` 这一个 `SubApp`，自研渲染系统直接作为普通系统挂在主世界的 `PostUpdate` 里读数据。更多取舍细节见 [SubApp 机制与取舍](材料/SubApp机制与取舍.md)。

拿 Unity 类比，`SubApp` 相当于“另一套 PlayerLoop 加上一片私有场景数据”。官方 `RenderApp` 就好比把渲染线程的数据面也用 ECS 重新实现了一遍。

## 串起来看：一帧里到底发生了什么

把前面四个概念拼到一起，主世界视角下的一帧时间线长这样：

```text
runner 触发一帧（winit 窗口事件 / ScheduleRunner 定时 / run_once 单次）
└─ SubApps::update()
   ├─ main.update()：执行 Main 总调度
   │   First → PreUpdate → RunFixedMainLoop → Update → SpawnScene → PostUpdate → Last
   │                                              ↑游戏逻辑      ↑场景生成生效  ↑变换传播 + 渲染采集
   └─ （如果有其他 SubApp）：先 extract（主 World → 副 World 拷贝）→ 再跑它自己的调度（如 Render）
```

把 `app.update()` 往里再剥三层，会发现每层代码都非常薄：

1. **`App::update()`**：只做一次防重入检查（确认当前不在构建插件），然后直接调 `self.sub_apps.update()`。
2. **`SubApps::update()`**：按固定三步走：
   - 先跑 `main.run_default_schedule()`；
   - 再遍历每个子应用，依次执行 `extract(&mut main.world)` 和子应用的 `update()`；
   - 最后执行 `main.world.clear_trackers()`，清空主世界本帧的变更追踪标记。

   这里有两个实用细节：`SubApp::update()` 本质就是 `run_default_schedule()` 加 `clear_trackers()`；而且一个新创建的 `SubApp` 默认 `update_schedule` 是 `None`，如果你忘了设置它，它不会报错，只是每帧默默空转。
3. **`Main` 总调度的真实面貌**：它并不是什么特殊硬编码结构，而是一张使用单线程执行器（`SingleThreadedExecutor`）的普通调度表，里面只放了一个系统 `Main::run_main`：

```rust
pub fn run_main(world: &mut World, mut run_at_least_once: Local<bool>) {
    if !*run_at_least_once {
        for &label in &order.startup_labels { // [PreStartup, Startup, PostStartup]
            world.try_run_schedule(label);
        }
        *run_at_least_once = true;
    }
    for &label in &order.labels {             // 每帧七个阶段
        world.try_run_schedule(label);
    }
}
```

看完这段代码，三个常见问题一下子就通了：

- **为什么 `Startup` 只跑一次**：靠的是系统私有状态 `Local<bool>`，第一帧跑完三个启动调度后把布尔值翻成 `true`，之后就跳过，没有任何隐藏魔法。
- **为什么插件能随便插队**：`MainScheduleOrder` 里存的就是两个普通 `Vec`，`insert_after` 和 `insert_startup_before` 只是往列表中间插入一个调度标签。
- **为什么变更检测 `is_changed()` 的有效窗口是一帧**：因为每一帧末尾 `SubApps::update()` 都会调 `clear_trackers()`，把本帧的变更记录结算清零。

## 与 Unity 的概念对照

| Bevy 概念 | Unity 近似概念 | 核心差异 |
|---|---|---|
| `App` | PlayerLoop + 引擎启动装配 | 在 Bevy 里 `App` 是普通 Rust 对象，你可以在代码里持有它并手动调 `update()` |
| `World` | 所有活动对象仓库 + 全局单例 | 单一 `World` 装下全部数据；场景只是批量生成的实体集合 |
| `Schedule` | PlayerLoop 阶段（`Update` / `LateUpdate` 等） | 阶段是可插拔的数据结构，允许自定义，且阶段内自动多线程并行 |
| `SubApp` | 另一套 PlayerLoop + 私有数据容器 | 官方 `RenderApp` 就是把渲染数据单独隔成一个 `SubApp` |
| `System` | `MonoBehaviour.Update` | 不挂在具体对象上，而是通过参数显式声明读写数据的普通函数 |

## 相关阅读

- [数据层全景：World、Entity、Resource 与 Asset](材料/数据层全景：World、Entity、Resource与Asset.md)
- [Plugin 与 PluginGroup 机制](材料/Plugin与PluginGroup机制.md)
- [SubApp 机制与取舍](材料/SubApp机制与取舍.md)
- [System 与调度 DSL](材料/System与调度DSL.md)
- [DefaultPlugins 分类清单](材料/DefaultPlugins分类.md)
- [BSN 场景语法与 Unity 场景对比](材料/BSN场景语法与Unity场景对比.md)
- [glTF 加载链路：从磁盘到 Mesh3d](材料/glTF加载链路：从磁盘到Mesh3d.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
