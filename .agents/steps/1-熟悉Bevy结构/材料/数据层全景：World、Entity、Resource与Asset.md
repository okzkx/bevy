# 数据层全景：World、Entity、Resource 与 Asset

刚上手 Bevy 时，和数据相关的四个核心名词会同时扑面而来：`World`（世界）、`Entity`（实体）、`Resource`（资源）、`Asset`（资产）。它们在内存里各自怎么存？为什么 `Resource` 每种类型只能有一份？网格和贴图为什么不直接塞进组件，而要另建一套 `Assets<T>` 仓库？这篇文章把数据层四件套从底层结构到日常选型一次讲明白。

**核心判断：在 Bevy 0.19 里，`World` 是被动存放一切的总仓库，连 `Resource` 和 `Observer` 底层都挂在隐形实体上；`Entity` 和 `AssetId` 共用同一套“下标 + 世代”的 64 位编号防悬空，而组件字段里保存的 `Handle<A>` 正是连接 ECS 世界与大块共享资产世界的单向桥梁。**

![Bevy ECS 数据结构与一帧调度节拍](../_assets/bevy-ecs-schedule-loop.png)

## `World`：存放全部数据的被动总仓库

打开 `crates/bevy_ecs/src/world/mod.rs`，`World` 结构体里的字段按职责可以清晰地分成六组：

| 分组 | 核心字段 | 负责什么 |
|---|---|---|
| 实体管理 | `entities: Entities`、`entity_allocator` | 实体编号的分配与回收（带世代计数防悬空） |
| 组件存储 | `components`、`archetypes`、`storages`、`bundles` | 组件元数据与原型表（列式存储）——`Query` 遍历的底层底座 |
| 全局资源 | `components` + `resource_entities` | 资源底层其实是“挂在隐形实体上的组件”，下文展开 |
| 观察与移除 | `observers`、`removed_components` | 观察者回调注册表、组件移除记录 |
| 变更检测 | `change_tick: AtomicU32`、`last_change_tick`、`last_check_tick` | 全世界的逻辑时钟，支撑 `Changed<T>` 脏检测 |
| 命令队列 | `command_queue: RawCommandQueue` | 暂存 `Commands` 发出的延迟结构修改 |

理解 `World` 抓住三个要点就够了：

1. **`World` 是纯被动的容器**：它自己不会跑任何逻辑，所有变化都是挂在它上面的 `Schedule` 调度系统读写出来的。
2. **读写 `World` 只有三条通道**：
   - **普通系统参数**（最常用，由调度器自动安排多线程借用安全，详见 [System 参数与数据访问](System参数与数据访问.md)）；
   - **直接调 `World` 方法**（如 `world.spawn(...)`、`world.resource_mut::<T>()`，常见于引导代码、单元测试和外部手动驱动循环）；
   - **独占系统**（拿 `&mut World`，牺牲并发换完全自由）。
3. **和 Unity 的对应关系**：`World` 相当于把 Unity 里“所有已加载场景的活跃对象仓库 + 全部全局单例”合并成的一个大容器；Unity 里的切场景，在 Bevy 里本质上就是对 `World` 批量销毁旧实体、生成新实体。

## `Entity`：只占 8 字节的纯身份编号

### 内存布局：等价于一个 `u64`

在 `crates/bevy_ecs/src/entity/mod.rs` 里，`Entity` 的真实结构非常紧凑：

```rust
#[repr(C, align(8))]
pub struct Entity {
    index: EntityIndex,           // NonMaxU32（把 u32::MAX 留作占位哨兵 PLACEHOLDER）
    generation: EntityGeneration, // u32 世代号
}
// 字段顺序刻意按小端序排布，整体内存等价于一个 u64
```

比较两个 `Entity` 时直接走 `to_bits()` 转成 64 位整数比较（源码注释专门写明是为了让 LLVM 生成最优机器码）。因此 `Entity` 的 `Copy`、`Hash`、`Ord` 几乎零开销——在 `Query` 里顺手取出 `Entity`，或者在别的组件里存一个 `Entity` 字段引用另一个对象，成本都只是 8 字节。

### 世代号如何根治悬空引用（ABA 问题）

一个实体编号会经历五个状态：分配存活（`alive`）→ 销毁（`despawn`）→ 归还分配器（`freed`）→ **`generation` 世代号自增** → 未来复用同一个 `index` 分给新实体。

假如某个旧引用手里还拿着 `(index = 5, generation = 1)`，即使 5 号槽位后来被新实体占了（此时变成了 `generation = 2`），旧引用去查 `world.get_entity(old_e)` 依然只会安全地拿到 `None`，绝不会误读成新实体的数据——从类型层面彻底根治了 ABA 问题。

### 统一身份：游戏物体、资源和观察者全是实体

在 Bevy 0.19 里，`Resource` 底层挂在隐形实体上，`Observer` 本身也是一个挂着 `Observer` 组件的实体。也就是说，`World` 里几乎所有东西——游戏物体、全局资源、事件观察者——都共享同一套 8 字节实体身份体系。

### 与 Unity `GameObject` 对照

| 对比维度 | Unity `GameObject` | Bevy `Entity` |
|---|---|---|
| 本质 | 完整的 C# 对象（底层还有 C++ 平行对象），自带 `Transform` 和 `name` | 纯 8 字节编号，所有数据都在组件里 |
| 传递成本 | 托管对象引用，跨托管/原生层有双份维护开销 | 8 字节直接按值拷贝（`Copy`） |
| 悬空判空 | 重载了 `== null` 做假空判断 | `world.get_entity()` 返回 `Option`，编译期强约束判空 |
| 编号策略 | 实例 ID 递增不回收 | `index` 循环复用 + `generation` 世代隔离 |

## `Resource`：按类型寻址的全局单例

### 底层其实就是挂在隐形实体上的组件

在 Bevy 0.19.1 源码里（`crates/bevy_ecs/src/resource.rs`），`Resource` trait 的定义非常惊人：

```rust
pub trait Resource: Component {}
```

每个全局资源底层都对应着一个**隐形实体**（`World` 里的 `resource_entities` 负责维护 `ComponentId → Entity` 的映射）。这不只是个冷知识，它直接带来三大统一：资源天生支持变更检测（`Changed`），天生能被 `Observer` 观察增删，整个引擎用一套底层存储就能同时服务组件和资源。

### 为什么每种类型只能有一份？想要多份怎么办？

每类型只能存一份，**不是存储层做不到，而是刻意选择的 API 寻址方式**。写 `Res<Time>` 或 `world.resource::<Time>()` 时，全部寻址信息就是类型 `Time` 本身，不需要传任何字符串键或 ID，查找极薄极快。整个 ECS 的寻址轴因此干净地分成两根：

| 数据形态 | 寻址键 | 语义 | 系统访问参数 |
|---|---|---|---|
| `Resource` | **编译期类型** | 全游戏唯一的服务、配置或仓库 | `Res<T>` / `ResMut<T>` |
| `Component` | **运行期 `(Entity, 类型)`** | 同类事物的多个独立实例 | `Query` / `Single` |

Bevy 内置的全局资源全都是天然单例：`Time`、`Assets<T>`、`Schedules`（所有调度表）、`MainScheduleOrder`、`AppTypeRegistry`、`ClearColor`。

如果你在业务里发现某种资源“需要两份以上”，有三条正规出路：

1. **用 newtype 起不同类型名**：例如 `struct PlayerStats(Stats)` 和 `struct EnemyStats(Stats)`，让类型本身区分身份。
2. **在单个资源里装集合**：`Assets<T>` 本身就是最标准的样板——全游戏只有一个 `Assets<Mesh>` 资源，里面按 `AssetId` 装下成千上万个网格（自研渲染器的 GPU bindless 资源池也是同样的形状）。
3. **升级为实体 + 组件**：比如游戏从单相机变成多相机时，就不再用单例资源，而是变成多个带 `Camera` 组件的实体，访问参数从 `Res` 换成 `Query` 或 `Single`。

还要留意一个容易踩的坑：**`insert_resource` 是静默覆盖的**。如果两个插件先后插入了同一种配置资源，不会有任何报错，后插的会直接把前一个的值顶掉。

### 日常使用速查

- **声明与注入**：给结构体加上 `#[derive(Resource)]`，启动时用 `app.init_resource::<T>()`（按 `Default` / `FromWorld` 初始化）或 `app.insert_resource(val)` 放进 `World`。
- **系统访问**：`Res<T>` 只读、`ResMut<T>` 可写（会触发变更检测）、`Option<Res<T>>` 容忍资源缺失。
- **非线程安全资源**：`NonSend<T>` / `NonSendMut<T>` 用于不能跨线程传递的对象（例如操作系统窗口集合 `WinitWindows`），使用它的系统会被自动固定在主线程运行。
- **系统私有状态**：如果一份状态只有单个系统自己用、不需要全游戏共享，用 `Local<T>` 而不是 `Resource`（详见 [System 参数与数据访问](System参数与数据访问.md)）。

## `Asset`：为大块共享数据另设的仓库

### 为什么不直接把网格和贴图塞进组件

ECS 的原型表是按列紧凑排布的，专门用来高效遍历成千上万个小尺寸、每实体各不相同的组件（如 `Transform`、`Velocity`）。而网格、贴图、音频这类**资产（Asset）**特点完全相反：单份体积很大、会被几百上千个物体共享同一份、通常从磁盘异步加载，还需要支持热重载和跨运行稳定引用。如果把几兆的顶点数组直接塞进组件，不仅会把 CPU 缓存撑爆，也没法表达“100 棵树共用同一份树干网格”。

因此 Bevy 为资产建了一套独立的存储体系，由四个核心类型配合工作：

- **`Assets<A>`**：它本身是一个全局 `Resource`，内部维护两份存储——主路径是带世代槽位的紧凑数组 `dense_storage`，辅路径是供手动注册稳定 ID 用的 `hash_map<Uuid, A>`，外加一个资产变更事件队列。注意：**每份资产是这个仓库里的值，不是实体**，资产仓库本身不知道外界有多少实体在用它。
- **`Handle<A>`（句柄）**：指向某份资产的凭证，分两种形态：
  - `Handle::Strong(Arc<StrongHandle>)`：强引用计数句柄，带着索引、世代和路径元数据，只要还有至少一个强句柄活着，资产就不会被卸载。
  - `Handle::Uuid(Uuid)`：基于 UUID 的稳定常量句柄，适合跨运行固定引用，但**不负责保活**。
- **`AssetId<A>`**：极轻量的纯 ID，可免费 `Copy`，默认是 `AssetIndex { generation: u32, index: u32 }`（同样打包成 64 位整数），手动注册时则是 `Uuid`。源码注释明确说明它允许指向已经卸载的资产，所以用它查 `Assets::get(id)` 时返回 `Option<&A>`。
- **完全开放的 `Asset` trait**：不止内置的 `Mesh` / `Image`，任何类型只要派生 `#[derive(Asset)]`（满足 `VisitAssetDependencies + TypePath + Send + Sync + 'static`）并调用 `app.init_asset::<T>()`，就是完全平等的一等资产。

### 异步加载与自动卸载

走文件加载时，整条生命周期非常平滑：传入路径字符串调 `AssetServer::load` → 立刻返回一个可用的强 `Handle`（此时文件还没读完）→ 后台线程池跑对应的 `AssetLoader` 解析文件 → 所有子依赖就绪后发出 `AssetEvent::LoadedWithDependencies` 并写入 `Assets<A>` 仓库 → 当所有实体和变量都释放了强句柄、引用计数归零后，资产自动卸载回收。

### 与 Unity 资产系统对照

| 概念 | Unity | Bevy |
|---|---|---|
| 资产本体 | Project 面板导入后的资产对象 | `Assets<A>` 仓库里存放的值 |
| 引用凭证 | 磁盘 GUID 引用 → 运行时 `instanceID` | `Handle<A>`（强句柄保活；UUID 类似弱引用） |
| 加载管线 | `AssetDatabase` + `Importer` | `AssetServer` + `AssetLoader`（全异步） |
| 卸载时机 | `Resources.UnloadUnusedAssets` 或 Addressables 手动释放 | 强句柄引用计数归零自动卸载 |

## 变更检测与 `Commands` 的底层位置

把前文 `World` 表格里最后两项单独点出来，因为它们直接关系到渲染取数和帧内时序：

- **变更检测（Change Detection）**：`World.change_tick: AtomicU32` 是全世界的逻辑时钟。每次通过 `&mut` 或 `DerefMut` 改写组件或资源，数据上的时间戳就会更新为当前时钟刻度；每个系统记录自己上次运行和本次运行的时钟窗口，数据时间戳落在这个窗口内就满足 `Changed<T>`。每一帧结尾 `SubApps::update()` 会调用 `main.world.clear_trackers()` 结算清理（这也是为什么 `SubApp` 的 `extract` 必须赶在 `clear_trackers()` 之前运行，详见 [SubApp 机制与取舍](SubApp机制与取舍.md)）。
- **`Commands` 延迟生效**：普通系统通过 `Commands` 写进 `command_queue` 的增删实体操作，不会在当前函数里立刻落进原型表，而是在依赖边同步点或调度表末尾统一生效（详见 [实体写路径：Bundle、Commands 与 Query 改值](实体写路径：Bundle、Commands与Query改值.md)）。因此渲染采集系统不能假设同一个系统里刚 `spawn` 的实体马上就能被 `Query` 查到。

## 数据到底该放哪：一张选型判定表

写新功能时拿不准数据该放哪，按下面三行对照表就能直接定下来：

| 数据特征 | 应该放哪 | 典型例子 |
|---|---|---|
| 全游戏永远只有一份 | **`Resource`** | `Time`、键盘输入状态、`Assets<T>`、全局渲染配置 |
| 每个对象各有一份、体量小、跟着实体一起生灭 | **`Component`** | `Transform`、`PointLight`、每个敌人的血量 |
| 会被多个实体共享、体量大、生命周期独立、常来自磁盘 | **`Asset`**（实体组件里只存 `Handle<A>`） | `Mesh`、`Image`、`GltfMaterial`、音频文件 |

遇到灰色地带按两条原则处理：第一，哪怕某个大贴图目前只有一个实体用，也应该放进 `Assets<Image>`、组件里只存 `Handle<Image>`，别为了省一次查表把几兆字节塞进组件原型表；第二，一旦某个全局单例长成了多实例（例如从单相机扩展成多相机），果断从 `Resource` 迁去“实体 + 组件”，不要勉强给 `Resource` 造多键变通。

## `Entity` 与 `AssetId` 的同构设计，以及对自研渲染器的意义

把 `Entity` 和 `AssetId` 并排放在一起看，会发现它们几乎是同一套“槽位下标 + 世代号”模式在两个领域的复刻：

| 维度 | `Entity` | `AssetId<A>` |
|---|---|---|
| 内部结构 | `index(u32)` + `generation(u32)` | `AssetIndex { generation(u32), index(u32) }`（或 `Uuid`） |
| 回收分配器 | `Entities` 回收下标，世代自增 | `AssetIndexAllocator` 回收下标，世代自增 |
| 数据存放位置 | 组件存在原型表，身份记在 `World.entities` | 资产值存在 `Assets<A>` 紧凑槽位 |
| 失效读取行为 | `world.get_entity` 返回 `None` | `assets.get` 返回 `None` |
| 保活机制 | 无需引用计数（数据随实体销毁） | 靠强 `Handle` 的引用计数保活 |

这种同构设计对我们的自研 Vulkan 渲染器非常顺手，有三个直接用处：

1. **GPU bindless 资源池直接拿 `AssetId<A>` 当键**：它天生支持 `Copy`、`Hash`、`Eq`，自带槽位加世代防复用的性质，渲染器只需维护一张 `AssetId → GPU 槽位` 的映射表，完全不用自己另造一套资产 ID。
2. **用强弱 `Handle` 承接流送驻留策略**：需要常驻显存的资源保留强句柄保活；准备换出的资源降级成弱引用或只留 `AssetId`，计数归零时自动随 Bevy 卸载流程回收。
3. **清晰的 CPU 取数桥梁**：渲染采集系统先通过 `Query<(&Mesh3d, &GlobalTransform)>` 拿到 `Handle<Mesh>`，再拿里面的 `AssetId` 去 `Res<Assets<Mesh>>` 取出顶点和索引上传到 GPU 池。组件里的 `Handle` 就是从 ECS 实体世界通往共享资产世界最干净的单向桥。

## 相关阅读

- [Bevy 结构笔记](../Bevy结构笔记.md)
- [System 参数与数据访问](System参数与数据访问.md)
- [实体写路径：Bundle、Commands 与 Query 改值](实体写路径：Bundle、Commands与Query改值.md)
- [glTF 加载链路：从磁盘到 Mesh3d](glTF加载链路：从磁盘到Mesh3d.md)
- [SubApp 机制与取舍](SubApp机制与取舍.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
