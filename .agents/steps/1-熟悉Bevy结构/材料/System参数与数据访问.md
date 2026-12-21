# System 参数与数据访问

写 Bevy 的系统函数时，参数列表里会反复见到 `Query`、`Res`、`ResMut`、`Commands`、`Local`、`Single`、`Gizmos`、`MessageReader`、`On<...>` 等各种类型。新手最常困惑三件事：系统参数到底有哪些可选？为什么 `Gizmos` 可以直接写，而 `Assets<T>` 必须包在 `Res` 里？`Commands` 发出的命令到底什么时候才会真正生效？这篇文章把 Bevy 0.19 的参数体系和同步规则一次讲清。

**核心判断：系统函数的参数列表不只是用来“拿数据”，它本身就是向调度器申报读写权限的声明单；所有存放在 `World` 里的数据都必须通过实现了 `SystemParam` 的访问器来借用，而所有结构性改动都会先记进命令队列，等到安全同步点再统一生效。**

## 先记住三条核心规则

在看完整参数目录之前，先吃透这三条贯穿全局的规则：

1. **参数元组本身就是 `SystemParam`**：宏默认支持 1~16 个参数；一旦函数超过 16 个参数，要么拆分系统，要么用 `ParamSet` 或 `#[derive(SystemParam)]` 把相关参数打成自定义结构体。
2. **读写权限写在类型里，不写在 `mut` 关键字里**：调度器靠 `Res<T>` 还是 `ResMut<T>`（或者 `&T` 还是 `&mut T`）来判定只读还是可写；变量名前面的 `mut` 只是 Rust 的绑定可变性，调度器看不到它。
3. **注意 `'w` 和 `'s` 两个生命周期**：访问器签名里常见的 `'w` 表示借自 `World` 的数据，`'s` 表示存在系统自己私有状态里的数据（比如 `Query` 缓存、`Local` 变量、命令队列）。

按数据来源分，常见系统参数可以收进四类：

| 数据来源 | 代表参数 | 特点 |
|---|---|---|
| `World` 里的全局单例 | `Res<T>` / `ResMut<T>` | 全世界只有一份，用类型当键 |
| `World` 里的多实体组件 | `Query<D, F>` | 按条件遍历匹配的实体和组件 |
| 系统自己的私有状态 | `Local<T>` | 每个系统实例独享一份，不参与调度冲突 |
| 带前置校验的快捷查询 | `Single<D, F>` / `Populated<D, F>` | 条件不满足时直接跳过整个系统，不报错 |

## 常用 `SystemParam` 全量速查

### 组件查询：`Query`、`Single` 与 `Populated`

最常用的组件查询写成 `Query<D, F>`，其中 `D`（`QueryData`）声明**要取哪些数据**，`F`（`QueryFilter`）声明**怎么筛选实体**：

- **`D` 里常见写法**：`&T`、`&mut T`、`Entity`、`Option<&T>`、`Option<&mut T>`、`()`（只过滤不取数据）、元组（同时满足）、`AnyOf<(A, B)>`（至少满足其一）、`Has<T>`（返回布尔值），以及关系组件 `&ChildOf`（父节点）和 `&Children`（子节点列表）。
- **`F` 里常见写法**：`With<T>`、`Without<T>`、`Added<T>`、`Changed<T>`、`Spawned<T>`、`Or<(...)>`、`Has<T>`，以及多个过滤器拼成的元组。

另外有两个带自动校验的便捷参数，校验不通过时**会静默跳过本次系统执行，不会触发 panic**：

- **`Single<D, F>`**：要求世界里**恰好只有 1 个**匹配实体（可直接解引用读写字段）；如果有 0 个或 ≥ 2 个，系统本帧跳过。如果允许 0 个或 1 个，改成 `Option<Single<D, F>>`。
- **`Populated<D, F>`**：要求匹配结果**至少有 1 个**才跑系统，空集就跳过。如果只是想低成本判空、不想每帧遍历检查，配合 `.run_if(any_match_filter::<F>)` 更划算。

### 资源与世界只读视图

| 参数 | 行为说明 |
|---|---|
| `Res<T>` / `ResMut<T>` | 读取或修改全局资源；资源不存在时属于校验失败，默认 panic，Bevy 0.19 起也可按需配置成静默跳过或只警告一次 |
| `Option<Res<T>>` / `Option<ResMut<T>>` | 容忍资源缺失，没有时拿到 `None` |
| `NonSend<T>` / `NonSendMut<T>` | 访问不能跨线程传递的资源（如窗口句柄），会给系统打上 `NON_SEND` 标记并固定在主线程运行 |
| `Local<T: FromWorld>` | 系统私有的跨帧状态，下文单独展开 |
| `FilteredResources` / `FilteredResourcesMut` | 按白名单限制访问范围的动态资源视图 |
| `&World` | 整个 `World` 的只读全视图（少数允许直接写引用的参数之一） |

### 命令队列与延迟缓冲

- **`Commands`**：记录增删实体、插拔组件等结构性修改，等到同步点统一回放（下文详述）。
- **`ParallelCommands`**：配合并行遍历（`.parallel_scope()`）使用，每个工作线程各自记一份局部命令最后合并，不必退化成单线程独占系统。
- **`Deferred<T: SystemBuffer>`**：底层通用的延迟缓冲原语，供插件编写类似 `Commands` 的自定义缓冲参数。

### 消息、观察者事件与组件移除

- **缓冲消息**：`MessageReader<M>` / `MessageWriter<M>`（消息类型标记 `#[derive(Message)]`），采用双缓冲队列加各自游标，可跨帧读取。旧版本的 `EventReader` / `EventWriter` 已改为此名。
- **观察者事件**：`On<E, B>`（如 `fn on_add_mine(add: On<Add, Mine>, query: Query<&Mine>)`），用于触发即同步执行的观察者回调。
- **组件移除通知**：`RemovedComponents<T>`，用于读取哪些实体移除了指定组件。

### 独占访问与组合工具

- **`&mut World`**：一旦出现就会把系统标成 `EXCLUSIVE`（独占屏障），与所有其他系统互斥；可与 `Local`、`&mut SystemState<P>` 及它们的元组搭配。
- **`SystemChangeTick`**：拿到本系统上次和本次运行的逻辑时钟刻度，用于手写精细的变更检测。
- **`ParamSet<P>`**：当一个系统里需要两个互相冲突的 `Query` 时，用它包起来，通过 `p0()`、`p1()` 错开时间轮流借用。
- **`QueryLens<Q, F>`**：从已有的大查询里临时变造出窄一点的子查询视图。
- **`PhantomData<T>`**：泛型系统里的零开销占位符，不申请任何数据权限。
- **`#[derive(SystemParam)]`**：把一组常用参数打包成自定义结构体（要求结构体的每个字段本身都是 `SystemParam`）。

### 插件自定义参数：为什么 `Gizmos` 能裸写，`Assets<T>` 却不行

刚接触插件 API 时，很多人会对这件事犯迷糊：为什么系统参数里可以写 `mut gizmos: Gizmos`，却不能直接写 `meshes: Assets<Mesh>`？

判别口诀只有一句：**先问这个类型是存放在 `World` 里的数据，还是实现了 `SystemParam` 的访问器**。

| 类别 | 举例 | 能不能直接写在系统参数里 |
|---|---|---|
| **数据类型**（存放在 `World` 里） | `Time`、`Assets<T>`、`Transform`、各种组件 | 不能，必须包在 `Res` / `ResMut` / `Query` 等访问器里 |
| **内置参数类型**（实现 `SystemParam`） | `Res`、`ResMut`、`Query`、`Commands`、`Local`、`Single`、`ParamSet`、`&World` | 直接裸写，它们本身就是访问器 |
| **插件自定义参数**（实现 `SystemParam`） | `Gizmos`（来自 `bevy_gizmos`） | 直接裸写，和内置参数完全平权 |

打开 `bevy_gizmos` 源码看一眼 `Gizmos` 的内部结构就彻底明白了：

```rust
pub struct Gizmos<'w, 's, Config, Clear> {
    buffer: Deferred<'s, GizmoBuffer<Config, Clear>>, // 延迟缓冲：和 Commands 一样的队列模式
    pub config: &'w GizmoConfig,
    pub config_ext: &'w Config,
}

// 它的 SystemParam 实现直接委托给两个底层原语组成的元组：
type GizmosState<Config, Clear> = (
    Deferred<'static, GizmoBuffer<Config, Clear>>, // 前面提到的 Deferred 真实用法
    Res<'static, GizmoConfigStore>,                // 只读配置，方便检查是否启用
);
```

从这个样板可以看出三个很实用的规律：

1. `SystemParam` 是完全开放的协议，任何插件都可以用 `#[derive(SystemParam)]` 或手写实现来造自己的快捷参数。
2. `Gizmos` 内部两个字段对调度器来说都是只读的，因此多个画调试线的系统可以完全并行，画出来的线段先存在各自的 `Deferred` 缓冲里，等到同步点再统一汇总——和 `Commands` 的机制一模一样。
3. 写成 `Option<Gizmos>` 同样合法，配置组没初始化时会自动跳过。

想知道某个陌生类型能不能直接放进系统参数，查它的 rustdoc 里有没有实现 `SystemParam`，或者干脆写上去让编译器检查就行。对我们的自研渲染器来说，这套机制也很顺手：以后可以直接定义一个 `#[derive(SystemParam)] struct RenderContext<'w>` 把网格池、贴图池打包起来，让采集系统签名保持干净。

### 同一个系统里写多个 `Query` 的冲突规则

同一个系统里同时写多个 `Query` 时，只要它们**访问的组件类型互不冲突**就能共存；否则在系统初始化时会立刻 panic 并提示改用 `ParamSet`。

例如，在官方大气控制示例里，下面三个查询写在同一个系统里完全合法：

- `Query<(&mut Atmosphere, &mut GlobalTransform)>`
- `Query<&mut AtmosphereSettings, With<Camera3d>>`
- `Query<&mut Exposure, With<Camera3d>>`

哪怕它们命中的是**同一台相机实体**，依然不冲突——因为它们各自修改的组件类型两两不同。**冲突判定是按“组件维度”算的，不是按“实体维度”算的**。

顺便区分一下 `Single` 和 `Query + With` 的选型：如果逻辑强依赖场上恰好只有一个目标（比如唯一主相机），用 `Single` 最省心；如果系统每帧都必须跑（比如全局键盘输入监听），哪怕场上暂时没有目标实体也不能跳过，那就用 `Query + With`。

## `Commands` 的命令到底什么时候生效

`Commands<'w, 's>` 把待执行的命令列表存在系统私有状态 `'s` 里，只向 `World` 借用了实体编号分配器（`Entities` / `EntityAllocator`）。

**在系统函数运行期间，`Commands` 对 `World` 不会写入任何组件数据**。调用 `commands.spawn(...)` 时只干两件事：先向分配器预定一个马上可用的 `Entity` 编号（方便立刻建立父子关系），再把挂组件的操作压进命令队列。此时此刻，那个实体身上的组件在 `World` 里还不存在。

队列里积攒的命令，会在以下三个时机按先后顺序真正执行：

1. **依赖边上自动插入的 `ApplyDeferred`**：编译调度表时，`auto_insert_apply_deferred` 会计算每个系统前面隔了几个同步点，在带 `Commands` 系统的出边上自动插入 `ApplyDeferred`，并且尽量把多个延迟系统的命令合并到同一个同步点一起执行；如果边是用 `*_ignore_deferred` 连的，则跳过自动插入。
2. **手动显式安排的 `ApplyDeferred`**：它本身就是一个普通屏障系统，可以直接写进链条里：`.add_systems(Update, (a, ApplyDeferred, b).chain())`，保证 `b` 必然看得到 `a` 的改动。
3. **整张调度表末尾的收尾执行**：无论是多线程执行器还是单线程执行器，每张调度表结束时默认都会把剩下还没应用的命令全部刷进 `World`（`apply_final_deferred` 默认为 `true`）。所以**跨调度表一定能看到上一阶段的改动**——例如 `Update` 里 `spawn` 的实体，到了 `PostUpdate` 必然已经存在。

注意一点容易误解的细节：即使切到单线程执行器（`SingleThreadedExecutor`），也**不会**每跑完一个系统就立刻刷一次命令，而是同样攒在未应用列表里，等到同步点或调度表末尾再统一刷新。

由此可以记住一条很清楚的可见性规则：

- 同一个 `Schedule` 内、没写先后关系的两个系统：不能指望看到对方这帧发出的命令；
- 同一个 `Schedule` 内、写了 `.before` / `.after`（且没用 `ignore_deferred`）：后跑的系统一定能看到前面系统的命令；
- 跨 `Schedule`（如 `Update` 到 `PostUpdate`）：一定能看到。

如果需要精细控制，还有几个进阶入口：`commands.queue(|world: &mut World| { ... })` 可以塞入自定义闭包命令（支持返回 `Result` 并由 `queue_handled` 接管错误）；在独占系统里可以直接调用 `world.flush()` 立即应用命令；也可以通过 `ScheduleBuildSettings::auto_insert_apply_deferred` 全局关闭自动插入（注意关闭后连 `.chain()` 也不会自动插，全部推迟到调度表末尾）。

拿 Unity DOTS 类比，`Commands` 就像 `EntityCommandBuffer`（先录制命令、在回放点统一提交），`ApplyDeferred` 就是回放点，调度表末尾相当于帧末兜底提交。

### 为什么启动系统里常常同时出现 `Commands` 和 `ResMut<Assets<T>>`

以官方 `examples/3d/3d_shapes.rs` 的初始化函数为例，参数列表同时写着四样东西：

```rust
mut commands: Commands,                            // 延迟写入实体与组件
mut meshes: ResMut<Assets<Mesh>>,                  // 立刻写入网格资产
mut images: ResMut<Assets<Image>>,                 // 立刻写入贴图资产
mut materials: ResMut<Assets<StandardMaterial>>,   // 立刻写入材质资产
```

它们分工的原因非常实在——**看你当场需不需要拿到返回值**：

- `Assets::add(...)` 必须当场把 `Handle` 返回给你，好立刻塞进 `Mesh3d(handle)` 组件里；命令队列拿不到返回值，所以只能用 `ResMut<Assets<T>>` 同步直接改。
- 生成实体不需要在同一个函数里马上读回组件，走 `Commands` 延迟成批提交更省开销。

另外别把资产入库和 GPU 上传混为一谈：`ResMut<Assets<Mesh>>` 改的只是 CPU 侧的内存仓库，GPU 上传是由后续渲染阶段负责的。而 `Res<AssetServer>`（只读异步加载入口，立刻返回占位句柄）和 `ResMut<Assets<T>>`（资产仓库本体，同步插入）是一对“入口 + 仓库”，靠 `Handle` 衔接在一起。

## `Local`：系统自己的跨帧私有变量

`Local` 的底层定义非常直白：

```rust
pub struct Local<'s, T: FromWorld + Send + 'static>(pub(crate) &'s mut T);
```

因为 Bevy 的系统只是普通函数，没有对象的 `this` 或 `self` 可以挂成员变量，`Local<T>` 就是专门用来**给单个系统存跨帧私有数据**的工具：

- **存活在系统私有状态 `'s` 里**：不需要放进 `World`，跟着系统本身跨帧存活。
- **初值来自 `FromWorld`**：凡是实现了 `Default` 的类型都自动实现了 `FromWorld`（比如 `Local<Stopwatch>` 首帧自动默认构造）；如果初始化时需要读取 `World`，自己实现 `FromWorld` 即可。
- **每个注册实例各自一份**：哪怕把同一个函数 `add_systems` 两次，两个实例拿到的也是两份互不干扰的 `Local`；想要跨系统共享，必须改用 `Res`。
- **调度零开销**：不占用任何 `World` 读写权限，永远不会和别的系统冲突。
- **典型用例**：前面见过的 `Main::run_main` 就是靠 `run_at_least_once: Local<bool>` 实现“启动调度只跑第一帧”。
- **需要重置时自己动手**：比如 `*stopwatch = Stopwatch::default()`。

选型一句话就够：**全局或多个系统都要看的数据用 `Res`，只有当前这一个系统自己用的状态用 `Local`**。拿 Unity 类比，它相当于 `MonoBehaviour` 或 DOTS 系统的私有成员变量。

## 高频疑问速查

| 常见问题 | 直接回答 |
|---|---|
| `Res<T>` 能直接写成 `T`、`&T` 或 `mut T` 吗？ | 都不行。系统不能直接拿走 `World` 里的所有权；裸引用 `&T` 没有实现 `SystemParam`（允许裸引用的极少数特例只有 `&World`、`&Archetypes`、`&Components`、`&Entities`）；而 `mut` 不属于类型，调度器必须靠 `Res` vs `ResMut` 区分读写 |
| `Assets<T>` 里的 `T` 只能是官方内置那几种吗？ | 不是。任何加上 `#[derive(Asset)]` 并调用 `app.init_asset::<T>()` 注册的自定义类型都是完全平等的资产 |
| 为什么写 `Res<Assets<T>>` 而不是直接写 `Assets<T>`？ | `Assets<T>` 是存放在 `World` 里的一个 `Resource`，系统只能通过 `Res` / `ResMut` 访问器去借用，不能直接裸传数据类型 |
| 为什么不能在参数里直接写组件 `Transform`，非要写 `Query<&Transform>`？ | 组件是按实体存的，只写 `Transform` 根本不知道你要读哪一个实体的；`Query` 用来遍历多个实体，明确只要唯一一个时用 `Single<&Transform>` |
| `Res<T>` 和 `Single<T>` 是不是一回事？ | 理念相近，而且在 0.19 里共用同一套 `SystemParamValidationError` 参数校验框架，但保证来源和失败后果不同：`Res` 的唯一性靠**存储结构保证**（按类型存，插两次直接覆盖，永不歧义），缺失默认 panic（属于接线错误）；`Single` 的唯一性靠**每帧扫描数据校验**，遇到 0 个或 ≥ 2 个就静默跳过（适合动态波动的场景状态） |
| 为什么每种 `Resource` 在 `World` 里只能有一份？ | 这是为了省去额外查表、让“类型本身就是键”的 API 设计选择；确实需要多份时，可以用 newtype 包装出不同类型、在单个资源里放集合，或者干脆升级成多个实体加组件（详见 [数据层全景](数据层全景：World、Entity、Resource与Asset.md)） |

## 相关阅读

- [System 与调度 DSL](System与调度DSL.md)
- [数据层全景：World、Entity、Resource 与 Asset](数据层全景：World、Entity、Resource与Asset.md)
- [实体写路径：Bundle、Commands 与 Query 改值](实体写路径：Bundle、Commands与Query改值.md)
- [Bevy 结构笔记](../Bevy结构笔记.md)
- 官方参考示例：`examples/ecs/system_param.rs`、`examples/ecs/fallible_params.rs`、`examples/ecs/custom_query_param.rs`、`examples/ecs/message.rs`、`examples/ecs/observers.rs`、`examples/3d/anisotropy.rs`

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
