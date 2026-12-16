# Bevy World 与场景生命周期：换关清场清什么、不清什么

一个闯关游戏要从第一关切到第二关：上一关的怪物实体、关卡 UI、音效引用、Boss 已死标记，进新关之前都得清干净；与此同时，又绝不能把 `Time`、`AssetServer`（资产加载与路径解析服务）和渲染器上下文这些引擎级底座一起拆掉。

和它常常一起被问到的是另一个架构问题：`ash_renderer` 里的 Vulkan 设备、交换链、描述符表、网格池，为什么做成 ECS（实体组件系统）里的 `Resource`，而不是全局静态变量？

**Bevy 的 World 是伴随整个程序运行的引擎数据库，换关清理的是挂在上面的五层场景内容，而不是删掉 World；而且资产强引用归零只会清掉 CPU 侧容器，GPU 显存里的网格、贴图和槽位必须另等 GPU 确认用完后才回收。**

先交待几个贯穿全文的词：这里说 World 是“进程级数据库”，是因为它统一存着所有实体、组件和全局资源，和整个 `App` 同生共死；“场景内容层”指跟着关卡进场和退场的那部分东西；“强引用句柄”（`Handle::Strong`）指只要还有一份存在、就会阻止资产被卸载的句柄；“引用计数归零”指最后一份强引用句柄被销毁（Drop）；“上传票据”是 CPU 用来确认某批传输拷贝已完成的时间线编号；“延迟回收”指把要退场的显存资源先放进待回收队列，等 GPU 彻底不再读取后再销毁或复用。

读完这篇，你可以直接列出换关清场清单、判断一个渲染对象该不该做成 `Resource`，也能追踪一个实体被 `despawn`（从 World 删除）后，CPU 资产和 GPU 显存槽位分别要跨过几个帧边界才真正释放。

## 1. World 是进程级数据库，渲染器是挂在它上面的一组系统

在 Bevy 里，World 是实体、组件和全局资源的统一容器。`Time`、`Assets<T>`、`ButtonInput<T>` 这些全局状态以 `Resource`（World 里按类型唯一存放的值）的形式住在里面；窗口不是 Resource，而是一个挂着 `Window` 组件的实体（主窗口额外带 `PrimaryWindow` 标记）；相机、灯光、模型也都是实体。整个程序运行期只有一个主 World，关卡只是作为一批实体加载进这个 World，并没有“删掉主 World 再开下一关”的引擎接口。

`ash_renderer` 没有自己另开一条渲染循环，它本身就是挂在这个 World 调度上的三组系统（注册在 `driver/mod.rs` 与 `driver/upload/mod.rs`）：

- `flush_uploads` 挂在 `Last`（每帧末尾阶段），排在 `draw_frame` 之前，负责排空回收队列并把有变动的资产上传到 GPU；
- `draw_frame` 也在 `Last`，负责处理窗口缩放、等 `fence`（CPU 用来确认 GPU 已执行完某次提交的完成通知）、向交换链取图、组装绘制列表并提交命令；
- `teardown_vulkan` 挂在 `OnAppExitSystems`，在窗口销毁之前按依赖反序拆除全部 Vulkan 对象。

正因为渲染系统直接跑在 Bevy 调度器上，Vulkan 设备、交换链、描述符表、网格池这些对象必须是调度器认识、能做借用检查的资源：系统参数里写 `Res<Context>`、`ResMut<MeshPool>`，调度器就能管住读写冲突；初始化失败时资源干脆不插入，`draw_frame.run_if(resource_exists::<Context>)` 让整个渲染循环安全跳过。退出时也是同一套顺序：`ExitSystems` 发出退出信号 → `OnAppExitSystems` 拆除 Vulkan → `despawn_windows` 最后销毁窗口。

把 Vulkan 对象做成 ECS `Resource` 和做成全局静态变量，差别落在四个很实在的地方：

| 对比维度 | ECS `Resource` | 全局静态变量 |
|---|---|---|
| 读写冲突控制 | 调度器自动检查 `Res` / `ResMut`：同一系统内冲突直接报错，不同系统间写冲突自动串行 | 自己手写 `Mutex` / `RwLock` 或 `unsafe`，访问点四处散落 |
| 退出拆除顺序 | 在 `OnAppExitSystems` 由 `teardown_vulkan` 按 `init_chain!` 显式反序移除（依赖者先拆，`Context` 最后） | 进程退出时静态对象析构顺序不可控，窗口句柄可能早已失效 |
| 初始化失败处理 | 初始化链全部成功才统一插入，任一步失败则一个都不插，下游系统用 `run_if` 整体跳过 | 需要自己维护一堆 `Option` 和初始化标志，防错代码到处都是 |
| 多实例能力 | `#[derive(Resource)]` 只是类型标记，同一类型可以在不同 World 里各放一份 | 整个进程只有一份，无法隔离 |

顺带澄清一个常见误解：`Resource` 本身只是一个空的标记 trait（定义为 `pub trait Resource: Component {}`），加上 `#[derive(Resource)]` 并不会让类型绑死某个全局 World，它依然是普通的 Rust 结构体，真正把所有权交给某个 World 发生在 `world.insert_resource(value)` 那一刻。

## 2. 单 World 的取舍，以及与 Bevy 官方渲染器的对照

`ash_renderer` 目前采用单 World 架构：`init_vulkan` 在 `Startup` 建好全部 Vulkan 资源后直接插进主 World，业务实体、相机、灯光和 `Context`、`MeshPool`、`BindlessTextureTable` 住在同一个库里；`draw_frame` 帧末直接读取主 World 的实例记录表和资源。好处是路径极短、零跨 World 拷贝；代价是渲染状态和主 World 同寿（主 World 本身就不换，所以“删 World 换关”在这里不会发生）。

Bevy 官方渲染器走的是双 World 路线：主 App 下面挂一个独立的渲染 `SubApp`（拥有自己独立的 World 和调度），每帧在 `Extract` 阶段把主 World 里需要绘制的数据拷贝进渲染 World，所有 GPU 资源全住在渲染 World 里。业务侧随便换关、删实体，完全碰不到渲染 World 的底层资源。

虽然 `ash_renderer` 没有建渲染 `SubApp`，但已经在数据边界上做好了一半解耦：`InstanceLedger`（`scene/mechanism/assets/instance_ledger.rs`）是按 `Entity` 索引的跨帧记录表，每一行只存网格句柄、材质句柄、世界变换矩阵、对象表槽号和绑定身份三元组，**不存任何 Vulkan 句柄或显存区间**（网格区间和贴图槽都在需要时按 `AssetId` 去 `MeshPool` / `ImageCache` 现查）。它扮演的正是官方渲染器里 `Extract` 产物的角色——将来如果想把 Vulkan 资源挪进独立 `SubApp`，记录表这一层的语义完全不用改。

至于 Unity 的 DOTS 为什么能整颗 World 创建和销毁，关键不在于 ECS 更强，而在于 Unity 的渲染状态本来就不住在 ECS World 里，而是由可编程渲染管线（SRP）独立持有。

## 3. 换关彻底清场的五层清单

既然不删主 World，换关时怎么保证上一关的残留清得干干净净？拆成五层，每一层各清各的：

### 第 1 层：状态机层——把“当前第几关”做成 `States`

```rust
#[derive(States, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
enum GameLevel {
    #[default]
    Level1,
    Level2,
}

app.init_state::<GameLevel>();
// 切关系统里：next.set(GameLevel::Level2);
```

`StateTransition` 调度在 `PreStartup` 之前跑一次，之后每帧排在 `PreUpdate` 之后；`OnExit`、`OnTransition`、`OnEnter` 以及绑定状态的清理系统都跑在这里。玩法代码在 `Update` 里写入 `NextState` 后，切换不会在当帧中途突然发生，而是留到下一帧的 `StateTransition` 统一按顺序执行：`DependentTransitions → ExitSchedules → TransitionSchedules → EnterSchedules`。

注意一个小细节：`DespawnOnExit` 发出去的是删除命令（Commands），命令要在同步点才生效，所以不要在新关的 `OnEnter` 里默认“上一关实体此刻已经从查询里彻底消失了”。

### 第 2 层：实体层——标记组件划边界，根实体管整棵场景树

普通的关卡实体，直接挂上 `DespawnOnExit(GameLevel::Level1)`（同族还有 `DespawnOnEnter`、`DespawnWhen`，以及只切换启用状态的 `DisableOnExit` / `EnableOnExit`，位于 `crates/bevy_state/src/state_scoped.rs`）。调用 `init_state` 时会自动注册对应的清理系统，它会带着 `Allow<Disabled>` 查出所有挂了标记的实体一并删除，**完全不依赖这些实体有没有挂在同一个父节点下**。

至于整关的 glTF 场景，走根实体加标记即可：

```rust
commands.spawn((
    WorldAssetRoot(asset_server.load(
        GltfAssetLabel::Scene(0).from_asset("levels/level1.gltf")
    )),
    DespawnOnExit(GameLevel::Level1),
));
```

`WorldAssetRoot` 表示“把这份 `WorldAsset`（序列化后的实体树资产）实例化成当前实体的子树”。退出关卡时根实体被 `despawn`，因为父子关系 `Children` 带了 `linked_spawn` 联带销毁属性，整棵场景子树会跟着一次性清掉。手动调用 `commands.entity(root).despawn()` 效果完全一样。

### 第 3 层：消息层——别让上一关的“玩家死亡”漏进下一关

`Messages<M>` 是双缓冲消息队列，`MessageReader` 只读自己上次游标之后的新消息。如果第一关末尾发出一条 `PlayerDied`，切进第二关没人清队列，新关的第一帧就会误读到上一关的死亡消息。可以用状态作用域消息扩展在切关时自动清空：

```rust
app.clear_messages_on_exit::<PlayerDied>(GameLevel::Level1);
app.clear_messages_on_enter::<LevelIntro>(GameLevel::Level2);
```

这两个扩展方法定义在 `crates/bevy_state/src/state_scoped_events.rs`。注意它们的执行顺序：源码明确提示，消息清理系统、`DespawnOnExit` 实体清理系统和自定义 `OnExit` 系统三者同处退出阶段，彼此没有固定先后——如果需要“先读完旧实体再清消息”，不要依赖默认调度顺序。

### 第 4 层：资产强引用层——实体清完，强引用自动归零

关卡实体上的 `Mesh3d` 和 `MeshMaterial3d` 里存着 `Handle::Strong(Arc<StrongHandle>)`。实体被删除时组件跟着 `Drop`，当一个资产的最后一份强引用句柄被销毁，它会往 `AssetHandleProvider` 的通道发一条 `DropEvent`，并在下一帧 `PreUpdate` 的 `Assets::<A>::track_assets` 里被移除。所以“清实体自动清资产”不需要游戏逻辑手动写 `release`。

唯一不会随实体自动消失的，是**你自己存进常驻 Resource 里的强引用句柄**——比如把 `Handle<Gltf>` 或预加载的 `Handle<WorldAsset>` 存在某个全局 Resource 里。切关时必须显式 `remove_resource` 或手动清空这份句柄，否则整套 glTF 资产家族会一直留在内存里。另外 Bevy `0.20-dev` 没有 `Assets::clear`，要手动移除某个资产需逐个调用 `Assets::<A>::remove(id)`。

### 第 5 层：系统私有状态与关卡级 Resource

`Local<T>` 是系统私有的跨帧状态（比如 `ResizeGate`、`FrameLogs`、`UploadState`），初始化一次后一直保留，绝不会随实体删除而重置。如果某个 `Local` 存的是“本关 Boss 是否已死”这类关卡事实，必须在 `OnExit` 里显式复位。

Bevy `0.20-dev` 的 `state_scoped` 模块只提供了随状态清理实体的标记组件，**没有内建“随状态自动移除的 Resource”**。关卡专用的 Resource 要么在 `OnExit` 里调 `commands.remove_resource::<T>()`，要么收进同一个结构并在切关时手动清空。至于 `ash_renderer` 的 `InstanceLedger` 和 `AssemblyCache`，它们按 `Entity` 维护，实体删除时 `update_ledger` 会自动清行并重估绘制列表，不需要切关额外干预。

### 五层在同一次换关里的完整时间线

1. 玩法系统在 `Update` 写入 `NextState<GameLevel>`；
2. 下一帧 `PreUpdate` 之后，`StateTransition` 跑退出阶段：执行 `OnExit(Level1)`、`DespawnOnExit(Level1)` 清理实体、`clear_messages_on_exit` 清空消息；
3. 同一调度紧接着跑 `OnEnter(Level2)`，新关实体和 `WorldAssetRoot` 入场；
4. 被删除实体的组件在命令应用时 `Drop`，其中的 `Handle` 强引用计数减一；
5. 下一个 `PreUpdate`，`Assets::track_assets` 消费 `DropEvent`，从 `Assets` 容器移走资产，随后在 `PostUpdate` 发出 `AssetEvent::Removed`；
6. `PostUpdate` 里，`ash_renderer` 的 `propagate_asset_changes` 把 `Removed` 记进 `AssetRetirements`；帧末 `Last` 的 `flush_uploads` 把对应显存条目送进延迟回收队列；
7. 再下一轮 `flush_uploads` 的排空阶段，等完所有未完成帧的 `fence`（网格和贴图还要额外等各自的上传票据）后，显存区间和槽位才真正归还复用。

由此可见，换关释放内存不是瞬时完成的：CPU 侧最快也要跨一两个帧边界，GPU 侧还要再多等一轮排空。

## 4. World 里的场景图是一片森林，不是单根树

World 的实体存储本质上是一张扁平表，并没有强制唯一的“场景根节点”。同一时刻可以并存多棵互不相干的树：关卡根、玩家、UI、相机、多个 `WorldAssetRoot` 实例。把关卡内容挂在同一个根实体下只是为了方便一键销毁的编排习惯；而 `DespawnOnExit` 靠组件标记工作，甚至不要求实体同根。

父子关系由一对成对维护的关系组件表达：`ChildOf(Entity)` 挂在子实体上表示“我的父实体是谁”，反向的 `Children(Vec<Entity>)` 由关系机制自动维护：

- 每个实体只能有一个 `ChildOf`（单父）；更换父实体时旧父的 `Children` 会自动同步更新；
- `Children` 声明了 `linked_spawn`，所以 `despawn` 父实体时会自动递归删除整棵子树（`crates/bevy_ecs/src/hierarchy.rs`、`relationship/mod.rs`）；
- 如果业务上需要“空间父节点 + 逻辑归属父节点”等多重关系，应定义自定义关系组件，而不是塞多个 `ChildOf`。

## 5. 引用计数归零只清 CPU，GPU 显存要等票据和 fence 才退场

### 强引用计数不在 `Assets<A>` 里，归零只发通知

`Assets<A>` 内部保存的是存储数组和事件队列，强引用计数本身住在 `Handle::Strong(Arc<StrongHandle>)` 的 `Arc` 里（通过 `Assets::get_strong_handle` 额外生成的独立强引用句柄则用 `duplicate_handles` 额外记数防止误删）。

最后一份 `Arc` 销毁时，`StrongHandle::drop` 只往通道里发一条 `DropEvent`；真正的移除发生在下一帧 `PreUpdate` 的 `Assets::<A>::track_assets`：先删掉 `AssetServer` 的路径元信息，再把数据从 `Assets<A>` 移走，压入 `AssetEvent::Unused`，如果资产原本确实存在再压入 `AssetEvent::Removed`，最后由 `PostUpdate` 的 `AssetEventSystems` 统一广播出去。整个过程确定、无需全表扫描，但是异步跨帧的。

### glTF 家族释放有两层，漏清实体就会泄漏资产

`Gltf` 根资产里强持有着 `scenes`、`meshes`、`materials`、`nodes`、`skins`、`animations` 的句柄；而 `WorldAsset` 里面又包着一整套 `World`，实例化出来的实体组件上同样挂着 `Mesh3d` 和 `MeshMaterial3d` 句柄。只有同时丢掉最后的 `Handle<Gltf>` **并且** 把实例化出的实体全部 `despawn`，强引用才会顺着家族树一路归零。如果只丢掉了根句柄却忘了删场景实体，模型和贴图会照样留在内存里。

### 路径缓存只管加载去重，不负责保活

同一路径重复调 `AssetServer::load` 时，`AssetInfos` 会查 `path_to_index`，只要资产还活着就直接返回同一个 `AssetIndex` 的新强句柄，不会重复读盘。但 `AssetInfo` 里只存了一份**弱引用**（`weak_handle`），不增加强引用计数——最后一份强句柄一归零，路径缓存条目就会连带删掉，下一关再 `load` 同一路径会重新读盘。想让公共资产跨关常驻，必须自己把一份强句柄存进常驻 Resource。

### CPU 资产删掉了，GPU 显存为什么还不能立刻销毁

引用计数只能清掉 CPU 容器和路径映射，管不到显存里的资源。`ash_renderer` 的显存驻留是独立维护的：

- `MeshPool` 按 `AssetId<Mesh>` 管理顶点和索引区间；
- `ImageCache` 按 `AssetId<Image>` 管理 `GpuImage` 和描述符槽；
- `InstanceTable` 管理对象表实例槽；
- `BindlessTextureTable` 管理贴图槽和采样器槽（采样器按引用计数 `users` 归零才回收）；
- 开启光线追踪时，`RayTracingGpu` 还要管理每个网格对应的 BLAS 加速结构。

这些资源在资产归零那一刻绝不能立刻销毁，因为 GPU 上尚未完成的绘制命令可能还在读它们。正确顺序永远是“先记退场、等完成证明、再归还复用”：

1. `PostUpdate` 里，`propagate_asset_changes` 收到 `AssetEvent::Removed` 后，把资产 ID 记进 `AssetRetirements`（`Unused` 只统计不动作；流送管理器主动淘汰也汇入同一份退场清单）。
2. `Last` 阶段的 `flush_uploads` 先执行 `drain_graveyards` 排空上一轮的延迟回收队列，再执行 `reclaim_retired` 把本帧新退场的网格区间、贴图对象、描述符槽和 BLAS 送进延迟回收队列（实例表换下来的旧对象槽也在此时入队）。
3. 下一轮 `flush_uploads` 执行 `drain_graveyards` 时，先等全部未完成帧槽的 `fence`（`frames.wait_all_inflight`）；其中网格区间、旧贴图和 overlay 图集还要额外等上传票据（`uploader.wait_until(max_ticket)`），防止窗口最小化时只有上传提交而没有图形提交。条件全部满足后，才真正销毁图像/BLAS、把区间和槽位归还空闲列表；同时被归还的对象表槽位会被补写清零，避免后续全表扫描读到旧数据。

拿一关的 Boss 走一遍全程：Boss 实体在 `StateTransition` 被 `DespawnOnExit` 删除 → 组件里的 `Handle<Mesh>` 引用归零 → 下一个 `PreUpdate` 的 `track_assets` 把网格移出 `Assets<Mesh>` → `PostUpdate` 发出 `AssetEvent::Removed` → `propagate_asset_changes` 记进 `AssetRetirements` → `Last` 的 `flush_uploads` 把网格区间送进延迟回收队列 → 下一轮 `flush_uploads` 等完帧槽 fence 和上传票据后归还显存区间。如果期间还有别的实体也在用同一个网格，强引用不会归零，后面的回收根本不会触发。

常驻大表加槽位复用的优势在这里一目了然：切换关卡只需要增删和复用数据槽位，整套渲染管线和描述符集绑定完全不用重建。

## 自测

1. 为什么换关不删主 World？World 里哪些东西不该跟着关卡一起清掉？
2. `DespawnOnExit` 为什么不需要把所有关卡实体挂在同一个根节点下？删除父实体时，子树靠什么机制一起被删掉？
3. 强引用句柄全部释放后，`Assets<T>` 里什么时候才真正没有这份资产？收到 `AssetEvent::Removed` 之后，GPU 槽位为什么还不能立刻复用？
4. 对同一个 glTF 路径重复调用 `AssetServer::load` 为什么不会重复读盘？为什么这个缓存不能保证下一关也不读盘？

## 相关阅读

- [场景三层含义：glTF scene、WorldAsset与引擎World](../../开发步骤/3-静态取数链路/3.1-ECS侧取数/场景三层含义：glTF scene、WorldAsset与引擎World.md)——World、WorldAsset 与场景内容三层概念区分
- [图形管线机制：打包清单、双集ABI与bindless下的角色](../../开发步骤/3-静态取数链路/3.4-管线与绘制/图形管线机制：打包清单、双集ABI与bindless下的角色.md)——渲染器管线与描述符集组织方式
- [变更检测与资产事件](变更检测与资产事件.md)——`AssetId` 身份/内容两层结构与 `AssetEvent` 详细语义

## 来源

- Bevy 源码（`0.20.0-dev` 快照，以符号名为准）：
  - `crates/bevy_ecs/src/resource.rs`（`Resource: Component`）、`crates/bevy_window/src/window.rs`（`Window` / `PrimaryWindow`）、`crates/bevy_ecs/src/system/system_param.rs`（`Local<T>`）
  - `crates/bevy_ecs/src/hierarchy.rs`、`crates/bevy_ecs/src/relationship/mod.rs`（`ChildOf` / `Children` 与 `linked_spawn`）
  - `crates/bevy_state/src/state_scoped.rs`、`app.rs`、`state_scoped_events.rs`、`state/transitions.rs`（状态作用域实体、消息与切换阶段顺序）
  - `crates/bevy_asset/src/assets.rs`、`handle.rs`、`lib.rs`、`server/info.rs`（`Assets`、`StrongHandle`、`DropEvent`、`track_assets`、`path_to_index`、`weak_handle`）
  - `crates/bevy_render/src/lib.rs`（`RenderApp` 与 `ExtractSchedule`）、`crates/bevy_gltf/src/assets.rs`、`crates/bevy_world_serialization/src/components.rs`、`world_asset.rs`、`world_asset_spawner.rs`
  - `crates/bevy_app/src/app.rs`、`crates/bevy_window/src/lib.rs`、`crates/bevy_winit/src/lib.rs`（`OnAppExitSystems` 与窗口销毁次序）
- 本仓代码（`ash_renderer`）：
  - `ash_renderer/src/driver/vulkan_lifecycle.rs`、`mod.rs`（`init_vulkan`、`init_chain!`、`teardown_vulkan`、`draw_frame` 注册）
  - `ash_renderer/src/driver/upload/mod.rs`、`reclaim.rs`（`flush_uploads`、`drain_graveyards`、`reclaim_retired`）
  - `ash_renderer/src/scene/mechanism/assets/instance_ledger.rs`、`asset_events.rs`（`InstanceLedger`、`AssetRetirements`、`propagate_asset_changes`）
  - `ash_renderer/src/render/resident/tables/bindless_texture_table.rs`、`instance_table.rs`、`render/resident/assets/mesh_pool.rs`、`image_cache.rs`、`render/core/device/slot_allocator.rs`
