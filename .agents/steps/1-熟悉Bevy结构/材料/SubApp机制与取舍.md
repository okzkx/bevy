# SubApp 机制与取舍

看到 Bevy 官方把渲染器放进单独的 `RenderApp`（一个 `SubApp`，子应用）里运行，很容易产生一连串疑问：`SubApp` 到底是什么？它自带多线程并行吗？一个普通桌面程序里到底创建了几个 `SubApp`？我们写自研渲染器时，要不要也照着建一个 `SubApp`？这篇文章把机制和工程取舍一次讲透。

**核心判断：`SubApp` 本身只是“独立 `World` + 独立调度 + 一条单向数据提取通道”的组合结构，它自己完全不提供多线程并行；官方渲染线程的并行是靠 `PipelinedRenderingPlugin` 另开线程加通道搬运出来的，代价是一帧延迟和双份状态同步的持续维护成本。**

## `SubApp` 的定位：通用机制，但官方目前只用来跑渲染

看 `crates/bevy_app/src/sub_app.rs` 顶部的官方注释，`SubApp` 的设计意图很明确：给那些需要和主游戏世界隔离的子流程（最典型的就是渲染线程）提供一份独立的 `World` 和独立的调度循环。

它的机制本质就是三样东西拼在一起：

1. 一个完全独立的 `World`（数据总仓库）；
2. 一个独立的 `update_schedule`（每帧要跑的调度表）；
3. 一条单向的 `extract` 通道——类型是 `Box<dyn FnMut(&mut World, &mut World) + Send>`，允许同时拿到主世界和子世界的可变引用，把主世界的数据拷贝或提取到子世界。

不过看本仓库 Bevy 0.19.1 的实际使用情况，桌面默认 `DefaultPlugins` 创建的子应用只有 `main`、`RenderApp` 和 `RenderExtractApp` 这三个（其中后两个都服务于官方渲染）。像 `bevy_pbr`、`bevy_core_pipeline`、`bevy_anti_alias`、`bevy_solari` 这些模块虽然到处都在调用 `sub_app_mut(RenderApp)`，但它们都是在往 `RenderApp` 里注册渲染系统，并不是另建新子应用。换句话说，**官方目前把 `SubApp` 只用在了渲染这一件事上**。

当然，`App` 暴露了完整的公开接口（`sub_app`、`sub_app_mut`、`get_sub_app`、`insert_sub_app`、`remove_sub_app`、`update_sub_app_by_label`），源码文档测试里也给出了自定义 `#[derive(AppLabel)] struct ExampleApp;` 的最小示例。除渲染外，理论上还可以用在两类场景：

- **进程内编辑器或工具宿主**：让工具界面世界和被编辑的游戏世界各自独享一个 `World`，互不污染。
- **同进程多世界模拟**：例如同时跑一份无头逻辑模拟和一份客户端表现，或者做 A/B 世界对比、回放预测。

### 什么时候才值得自己新建一个 `SubApp`

经验判断很简单：**默认永远先写普通系统**；只有下面三条同时满足时，才值得引入 `SubApp`：

1. 确实需要一个隔离的 `World`（两边的数据模型不同构，或者不能互相污染）；
2. 需要和主循环不同的执行节奏，或者要挪到独立线程上并行跑；
3. 数据流向是清晰的单向快照（主世界 → 子世界），而不是频繁双向读写。

官方渲染恰好三条全中，而像音频混音、常规物理这类需求，用普通系统和资源往往就足够了。

## 内部结构与每帧执行顺序

查看 `SubApp` 的核心字段：

| 字段 | 作用 | 容易踩的坑 |
|---|---|---|
| `world: World` | 自己独立的数据世界 | 和主世界完全隔离，不能直接用同一个 `Query` 跨世界读取 |
| `plugin_registry` / `plugin_names` / `plugins_state` | 子应用自己的插件状态 | 与主应用分开维护 |
| `update_schedule: Option<InternedScheduleLabel>` | 每帧跑哪张调度表 | 默认是 `None`，**忘了设置不会报错，只会静默不跑** |
| `extract: Option<ExtractFn>` | 双 World 数据拷贝函数 | 默认是 `None`，**忘了设置不会报错，只会静默不拷贝** |

`SubApp::default()` 只帮你准备最基础的骨架：新建一个空 `World`、初始化 `Schedules` 资源、把维护消息队列的 `message_update_system` 挂进 `First`。就连主应用 `main` 每帧跑 `Main` 调度，也是 `App::new()` 手动赋值进去的，并不是 `SubApp` 天生自带的。

每帧 `SubApps::update()` 的默认执行顺序是严格单线程串行的：

```text
1. main.run_default_schedule()          ← 主世界先跑完一整帧的逻辑调度
2. for 每个 sub_app:
       sub_app.extract(&mut main.world) ← 主世界此刻完全停写，由 extract 同步提取快照
       sub_app.update()                 ← 跑这个 sub_app 自己的调度，并在末尾清它自己的 trackers
3. main.world.clear_trackers()          ← 主世界的变更检测标记直到 extract 之后才清空
```

注意第 2 步和第 3 步的先后关系：`extract` 之所以能用 `Changed<T>` 只提取本帧改动过的数据，完全依赖“`extract` 跑完之后才清空主世界的 `trackers`”这个约定。如果自己手动调用 `update_sub_app_by_label`，这个清理时机需要自己留意。

## 并行性的真相：`SubApp` 本身不并行，`PipelinedRenderingPlugin` 才给并行

上面已经看到，`SubApps::update()` 只是一个普通的 `for` 循环——**`SubApp` 机制本身没有任何多线程并行**。

真正让“主线程跑下一帧逻辑、渲染线程画上一帧画面”同时发生的，是 `DefaultPlugins` 里默认启用的 `PipelinedRenderingPlugin`（位于 `crates/bevy_render/src/pipelined_rendering.rs`，在非 WASM 且开启 `multi_threaded` 特性时生效）：

- **实现方式**：它新建了一条独立的操作系统线程（渲染线程），并通过 `RenderAppChannels`（一对 `Sender<SubApp>` / `Receiver<SubApp>` 通道）把整个 `RenderApp` 连同里面的 `World` 在主线程和渲染线程之间来回传递。因为 Rust 里按值移动 `World` 只是移动顶层容器指针，并不拷贝实体数据本身，移动开销非常小。
- **付出的代价**：画面多出**一帧延迟**（渲染线程处理第 N 帧的同时，主线程已经在推进第 N + 1 帧）；同时为了接管“必须留在主线程做的提取和同步工作”，官方还专门多拆出了一个 `RenderExtractApp`。

## 桌面程序到底有几个 `SubApp`：创建期和运行期不一样

以官方 3D 示例 `3d_scene` 为例，在 `DefaultPlugins` 执行 `build` 期间，一共会创建 **3 个 `SubApp`**：

| `SubApp` 名称 | 直接创建者 | 触发路径 | `update_schedule` | `extract` 函数 |
|---|---|---|---|---|
| `main` | `App::empty()` | `App::new()` 必建，并把调度设为 `Main` | `Main` | `None`（被提取方） |
| `RenderApp` | `ExtractPlugin::build` | `RenderPlugin::build` 内部添加 `ExtractPlugin` 后创建 | `RenderRecovery`（包在 `run_if(renderer_is_ready)` 中） | `entity_sync + extract` |
| `RenderExtractApp` | `PipelinedRenderingPlugin::build` | 桌面多线程构建下默认加入 | `None`（刻意留空） | `renderer_extract` |

到了第一帧正式开始之前，主循环会调用 `PipelinedRenderingPlugin::cleanup`，这时归属关系会发生一次关键变化：

1. 调用 `app.remove_sub_app(RenderApp)`，把 `RenderApp` 从主程序的 `SubApps` 集合里摘出来。
2. 通过阻塞通道（`async_channel::send_blocking`）把整个 `RenderApp` 发给新建的 `std::thread` 渲染线程。
3. 渲染线程进入循环：收到 `RenderApp` → 执行 `render_app.update()` 跑完渲染调度 → 再通过通道把 `RenderApp` 发回主线程。

所以回答“到底有几个 `SubApp`”要分两个时期看：

- **构建期有 3 个**：`main`、`RenderApp`、`RenderExtractApp`。
- **运行期每帧主循环只遍历 2 个**：`main` 和 `RenderExtractApp`。`RenderExtractApp` 没有自己的调度表，它每帧只干一件事——在 `renderer_extract` 里等渲染线程把上一帧用完的 `RenderApp` 还回来，把新一帧快照提取进去，再把它发回渲染线程继续画。

对我们自研渲染器的宿主壳来说，这里有一个非常干净的推论：只要禁掉 `RenderPlugin`，`ExtractPlugin` 就不会挂进去，`RenderApp` 根本不会被创建；而 `PipelinedRenderingPlugin` 开头自带一行保护检查 `if app.get_sub_app(RenderApp).is_none() { return; }`，于是 `RenderExtractApp` 也不会创建。最终**宿主壳运行期只剩 `main` 这唯一一个 `SubApp`**，`SubApps::update` 里的子应用集合是空的，每帧只跑干净的主循环七阶段。

## 引入 `SubApp` 的成本与风险

如果以后考虑给自研渲染器也拆一个 `SubApp`，需要提前把成本和风险看清楚。

### 运行时成本

| 成本项 | 大小与量级 | 说明 |
|---|---|---|
| 一次性创建 | 可忽略 | 多建一个 `World` 和一套 `Schedules`，毫秒级开销 |
| 内存占用 | 与提取的数据量成正比 | `World` 空壳很小，主要开销是副世界里复制出来的组件副本和渲染包装结构 |
| 每帧提取耗时 | 视实现而定 | 用 `Changed` 做增量提取就很便宜；每帧全量拷贝实体则会变成内存分配大户 |
| 帧内同步停顿 | 每帧一次 | `extract` 同时可变借用两个世界，提取瞬间主世界必须完全停写 |
| 多线程并行 | 不是免费送的 | 必须像 `PipelinedRenderingPlugin` 那样自己建线程和通道，并接受一帧延迟 |

### 工程维护风险

1. **双份状态同步的长期负担**：同一份游戏数据在两个世界各存一份，实体删除、组件移除、资产卸载都必须靠 `RemovedComponents` 和 `AssetEvent` 手工同步。漏掉任何一条边界路径，就会出现显存泄漏或残留幽灵物体——这也是官方 `bevy_render` 提取层代码量庞大的根本原因。
2. **数据天然陈旧一帧**：子世界看到的永远是快照，如果要从渲染世界往主世界回传数据（比如拾取结果或回读信息），往往还会再叠一帧延迟，很多“为什么这帧改了没生效”的疑难杂症都出在这里。
3. **漏配会静默失效**：忘了设 `update_schedule` 或 `extract` 不会触发编译错或运行时报错，只会表现成“什么都没发生”。
4. **排查问题更绕**：日志、断点和错误处理都要区分主世界和子世界，跨线程的 panic 传播也更麻烦。

## 对自研渲染器项目的取舍

- **前期（大场景渲染跑稳之前）不碰 `SubApp`**：我们当初禁掉 `RenderPlugin`，省下来的很大一块复杂度就是这些双世界镜像、提取同步和跨线程搬运。单 `World` 直接在 `PostUpdate` 里读数据，做到零镜像、零同步提取代码，代价只是帧尾采集阶段和游戏逻辑串行。
- **后续演进路径**：如果将来通过真实性能数据（而不是猜测）发现帧尾渲染数据采集确实挤占了游戏逻辑的 CPU 预算，再考虑自建 `SubApp`——用 `Changed` 驱动增量提取，并参照 `PipelinedRenderingPlugin` 的通道模式挪到独立线程。本质上是用“双世界同步维护成本 + 一帧延迟”，去换取逻辑线程和渲染准备线程的并行。

如果将来需要动手实现，官方有两份现成范例可以直接对照：`examples/app/headless_renderer.rs`（主世界与渲染通道配合的完整示例）和 `crates/bevy_app/src/sub_app.rs` 里的文档测试（自建 `SubApp` 的最小写法）。

## 相关阅读

- [Bevy 结构笔记](../Bevy结构笔记.md)
- [DefaultPlugins 分类清单](DefaultPlugins分类.md)
- [Plugin 与 PluginGroup 机制](Plugin与PluginGroup机制.md)
- [数据层全景：World、Entity、Resource 与 Asset](数据层全景：World、Entity、Resource与Asset.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
