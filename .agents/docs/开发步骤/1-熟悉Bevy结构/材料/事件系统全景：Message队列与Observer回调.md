# 事件系统全景：Message 队列与 Observer 回调

在 Bevy 0.19 里，同时存在 `Message`（消息）和 `Event + Observer`（事件与观察者）两套看起来很像的机制，而且早期教程里常写的 `EventReader` / `EventWriter` 在新版本里已经改名。它们各自解决什么问题、底层怎么运行、一帧里的生效时机有什么区别，跟 Unity DOTS（例如 ProjectStorm 的 ECB 单帧实体事件系统）相比又各有什么优劣？这篇文章把两套机制一次拆明白。

**核心判断：Bevy 0.19 把“帧级广播流水”和“当下同步回调”彻底拆成了两套独立体系——`Message` 是双缓冲队列加独立游标，适合解耦的多方轮询；`Event + Observer` 在调用 `trigger` 的瞬间同步递归执行完，适合组件生命周期响应、实体定向处理和 UI 事件冒泡。**

## 两套事件机制先分清

先把两者的核心差异摆在同一张表里：

| 对比维度 | `Messages`（消息队列） | `Event + Observer`（触发回调） |
|---|---|---|
| 核心模型 | 发布-订阅广播：写入缓冲区，消费者按帧轮询 | 同步即时回调：在 `trigger` 调用点立刻执行观察者 |
| 生效时机 | 延迟生效：写完后按调度顺序在本帧或下一帧被读 | 立刻生效：在 `World::trigger` 的当前调用栈内全部跑完 |
| 底层存储 | `Messages<M>` 全局资源里的双缓冲 `Vec` | `World` 里的观察者注册表（哈希表查找），事件本身只是栈上临时值 |
| 消费次数 | 每个读取者恰好读到一次（靠游标去重） | 每个匹配到的观察者各执行一次 |
| 典型场景 | 帧级游戏事件流：伤害流水、道具拾取、状态通知 | 组件增删钩子、UI 点击冒泡、针对单个实体的定向回调 |

> 历史命名提示：Bevy 0.16 以前的 `Events<T>`、`EventReader`、`EventWriter` 就是现在的 `Messages<T>`、`MessageReader`、`MessageWriter`。当年把“缓冲队列”和“同步触发”都叫 `Event` 很容易混淆，所以从 0.19 起缓冲队列统一改叫 `Message`，同步触发才叫 `Event`。翻阅老教程时看到“Bevy Event”，多半指的是今天的 `Message`。

## `Messages`：双缓冲队列加独立游标

### 数据结构与双缓冲交换

`Messages<M>` 本身只是一个普通的 `Resource`（位于 `crates/bevy_ecs/src/message/messages.rs`），内部核心只有三个字段：

```rust
pub struct Messages<M: Message> {
    messages_a: MessageSequence<M>, // 上一帧留下来的旧缓冲
    messages_b: MessageSequence<M>, // 这一帧正在写入的新缓冲
    message_count: usize,           // 全局单调递增的消息总数
}

pub(crate) struct MessageSequence<M: Message> {
    messages: Vec<MessageInstance<M>>, // 没有事件实体，直接存在连续 Vec 里
    start_message_count: usize,        // 这个缓冲区里第一条消息的全局序号
}
```

- **写入消息**：调用 `write` 时，把消息包成 `MessageInstance { message_id, message }` 追加进 `messages_b`，然后 `message_count += 1`。其中的 `MessageId` 带着全局序号和 `#[track_caller]` 调用位置，事后还能按编号查回原消息（`get_message`）。
- **每帧换缓冲不做拷贝，只做交换**：`update()` 的实现只有三行：

```rust
pub fn update(&mut self) {
    core::mem::swap(&mut self.messages_a, &mut self.messages_b);
    self.messages_b.clear();
    self.messages_b.start_message_count = self.message_count;
}
```

每次更新只是把“本帧缓冲”切换成“上一帧缓冲”，并把更老的那一份清空。这意味着一条消息在内存里最多存活**两轮更新周期**（写入它的那一帧 + 下一帧）；如果超过两帧没人读，就会被静默丢弃。

### 每个读取者独立维护游标

`MessageCursor<M>` 结构体里只有一个字段 `last_message_count: usize`，用来记住“我已经读到全局第几条了”。读取时，它从当前游标位置跨过 `messages_a` 和 `messages_b` 顺序遍历新消息，读完就把游标推到最新的 `message_count`。

这个极简设计直接带来几条很省心的性质：

- **天然广播**：每个消费者系统各有各的游标，A 读完不影响 B，同一条消息可以被任意多个系统各读一遍。
- **每条恰好读一次**：同一个读取者读完后游标已经前进，再读一次就是空的，不会重复处理。
- **两帧宽的容错窗口**：只要没有连续两帧跳过读取，消息就不会丢；如果确实漏读了，可以通过 `missed_messages` 算出漏了多少条。
- **游标存在系统私有状态里**：`MessageReader<M>` 内部其实就是 `Res<Messages<M>>` 加 `Local<MessageCursor<M>>`；如果同一个系统既要读又要改同一种消息，使用 `MessageMutator<M>`（拿 `ResMut`），因为同时写 `MessageWriter` 和 `MessageReader` 会因资源冲突被调度器拦下。
- **读端自动并行**：多个 `MessageReader<M>` 只拿不可变 `Res`，调度器会自动并行执行；`MessageWriter<M>` 拿 `ResMut`，同类型消息的写者和写读之间自动串行化。需要时还可以用 `par_read` 并行遍历未读消息。

### 谁来驱动每帧换缓冲，以及基本写法

调用 `app.add_message::<M>()` 时，Bevy 会把 `Messages<M>` 插入为资源，并把它登记进 `MessageRegistry`。挂在 `MessageUpdateSystems` 里的 `message_update_system` 每帧会遍历登记表，给每种消息调一次 `update()`。如果逻辑跑在固定步长里，也可以切到信号模式（`signal_message_update_system`）对齐 `FixedUpdate` 的节奏。

看一段贴近 `examples/ecs/message.rs` 的常见写法：

```rust
#[derive(Message, Debug)]
struct DealDamage {
    pub amount: i32,
}

// 写入端
fn deal_damage_over_time(mut writer: MessageWriter<DealDamage>) {
    writer.write(DealDamage { amount: 10 });
}

// 读取端（每帧调用，游标自动向前推进）
fn on_damage(mut reader: MessageReader<DealDamage>, query: Query<&Health>) {
    for dmg in reader.read() {
        // 处理本帧收到的伤害消息
    }
}
```

顺序方面要留个心眼：如果写系统和读系统之间没写 `.before` / `.after`，读系统可能在本帧读到，也可能在下一帧读到——靠双缓冲兜底不会丢消息，但会有最多 1 帧的延迟波动；追求帧内确定性时，显式排一下先后顺序即可。

## `Event + Observer`：触发即同步回调

### 基本闭环与三个角色

先看一个最简示例，感受它和 `Message` 的截然不同：

```rust
#[derive(Event)]
struct Speak {
    message: String,
}

world.add_observer(|speak: On<Speak>| {
    println!("{}", speak.message);
});

world.trigger(Speak { message: "Hello!".into() }); // 这一行执行时立刻打印，不等下一帧
```

这套机制由三个角色构成：

- **`Event` trait**：要求 `Send + Sync + Sized + 'static`，带一个关联类型 `type Trigger<'a>: Trigger<Self>`，用来决定“哪些观察者会被叫醒、按什么顺序跑”。普通的 `#[derive(Event)]` 默认使用全局触发器 `GlobalTrigger`。
- **`Observer`（观察者）**：在 Bevy 0.19 里，观察者本身就是一个普通 `Entity`，身上挂着 `Observer` 组件，里面存着一个类型擦除后的系统函数（第一个参数必须是 `On<E>`）和上次触发编号 `last_trigger_id`。调用 `world.add_observer(...)` 本质上就是在 `World` 里生成一个这样的实体。
- **`On<'w, 't, E, B>`**：观察者函数的第一个参数，内部包着事件的可变引用 `&mut E`。这意味着**先跑的观察者可以直接原地修改事件里的字段**，后面排队的观察者和 `trigger` 返回后的调用方都能看到修改结果。

### 同步触发路径与注册表结构

调用 `World::trigger` 后，内部按固定三步同步执行：

1. **用组件 ID 当事件键**：`register_event_key::<E>()` 会为每种事件类型注册一个内部包装组件 `EventWrapperComponent<E>`，直接拿它的 `ComponentId` 当 `EventKey`。这样连没有 Rust 静态类型的动态事件也能用 `EventKey::new(component_id)` 接入同一套分发系统。
2. **查观察者注册表**：从 `World.observers` 里查出对应的 `CachedObservers`（三级结构，把全局观察者、监听某组件的观察者和挂在单个实体上的观察者分开存放）：

```rust
pub struct CachedObservers {
    global_observers: ObserverMap,                  // 监听全局所有此类事件
    component_observers: HashMap<ComponentId, ...>, // 只监听指定组件类型
    entity_observers: EntityHashMap<ObserverMap>,   // 只监听某个具体实体
}

pub struct Observers {
    // 5 个高频生命周期事件直接单独放字段，触发时省去一次哈希表查询
    add: CachedObservers,
    insert: CachedObservers,
    discard: CachedObservers,
    remove: CachedObservers,
    despawn: CachedObservers,
    cache: HashMap<EventKey, CachedObservers>,
}
```

3. **同步逐个执行**：按事件的 `Trigger` 策略遍历命中的观察者，调用 `ObserverRunner` 取出组件里的系统并同步运行。**全程没有任何队列**——事件数据就是 `trigger` 栈上的值（通过可变指针 `PtrMut` 传给每个观察者），等 `trigger` 返回时，所有观察者都已经跑完了。

### 防重入守卫与使用边界

- **同一次触发防自我死循环**：`World` 维护一个每次触发自增的全局 `trigger_id`。如果某个观察者发现自己的 `last_trigger_id` 等于当前触发号，就直接返回，避免环状触发把自己反复叫醒。不过，在观察者 A 里触发一个**全新的事件 B** 是完全允许的同步递归（比如官方示例里的地雷连锁爆炸），递归深度由业务自己控制。
- **支持运行条件与错误处理**：观察者同样可以挂 `.run_if(...)` 条件，函数返回 `Result` 时也会走统一错误处理器。
- **只能通过 `Commands` 改世界结构**：观察者运行时拿到的是 `DeferredWorld`，查询读取（`Query`、`Res`）立刻生效，增删实体或组件必须走 `Commands` 排到下一个同步点；因此独占系统（`&mut World`）不能当作观察者。

### `EntityEvent`：实体定向通知与层级冒泡

加上 `#[derive(EntityEvent)]` 的事件会携带一个目标实体（默认识别 `entity` 字段，也可以用 `#[event_target]` 手动指定）。触发时，`EntityTrigger` 跑完全局观察者后，会拿这个实体编号**直接去查 `entity_observers` 哈希表**，只执行通过 `world.entity_mut(e).observe(...)` 挂在那个实体身上的回调。

如果再进一步加上 `#[entity_event(propagate)]`，触发器会换成 `PropagateEntityTrigger`：它会沿着指定的遍历关系（默认是 `ChildOf`，也就是一路向父节点爬，也可以换成任何自定义 `Relationship`）逐层重设目标实体并触发观察者。中途任意观察者调用 `event.propagate(false)` 就能截停冒泡（也可以配置 `auto_propagate` 默认向上冒泡）——这正是前端和 UI 领域熟悉的事件冒泡加 `stopPropagation`。

### 内置组件生命周期事件

组件的 `Add`、`Insert`、`Remove`、`Discard`、`Despawn` 都是由 `EntityComponentsTrigger` 驱动的内置 `EntityEvent`。它们在**组件发生增删改的那一行代码当下**同步触发（不是拖到帧末！），所以你在 `add_observer(|_: On<Add, Mine>| ...)` 里的逻辑会在 `spawn` 生效的同一时刻立刻跑起来。上面结构体里给这五个事件留的专属字段，正是为了省下高频触发时的哈希表开销。

## 一帧时序对比：`Messages`、`Observer` 与 Unity DOTS ECB 事件

把三种事件机制放在同一条时间轴上，生效时机一目了然：

```text
Bevy Messages（双缓冲队列）：
  [帧 N 调度运行]   写系统 ──write──▶ messages_b
                    读系统（按调度顺序）──read──▶ 游标推进
  [帧末更新]        message_update_system 交换缓冲（messages_b 变为 messages_a）
  [帧 N+1]          读系统依然能读到帧 N 的消息（还在 messages_a 里）
  [帧 N+1 末]       再次交换缓冲，帧 N 的消息被清空

Bevy Event + Observer（即时回调）：
  trigger() 调用处 ──同步执行──▶ observer1 → observer2 → ... → 返回
  （组件 Add/Remove 等生命周期事件也在改动当下同步执行）

ProjectStorm（Unity DOTS）ECB 单帧实体事件：
  [帧 N 系统运行中] 写系统往 ECB 记录 CreateEvent(DamageEvent { ... })
                    （只是记命令，事件实体此时还不存在）
  [帧 N LateSimulation 末] EventSpawnSystem 回放 ECB，真正生成带 EntityEvent 标记的实体
  [帧 N+1 各系统组]        EventHandleSystemBase<T> 查询事件实体并逐个回调 OnHandleEvent
                           回调里再发的新事件，又被记进下一轮 ECB
  [帧 N+1 LateSimulation 末] EventDestroySystem 记销毁命令（下一帧回放时清除）
```

## 与 Unity DOTS（ProjectStorm ECB 单帧实体事件）深度对比

Unity DOTS 项目（以 ProjectStorm 的 `Assets/Modules/Common/EntityEventSystem/` 为例）普遍采用“事件实体 + ECB（EntityCommandBuffer，命令缓冲）”模式，由四个角色组成：

| 文件或模块 | 职责 |
|---|---|
| `EntityEventSystem.cs` | 定义 `EntityEvent` 空标记组件、`EventSpawnSystem`（在 `LateSimulationSystemGroup` 末尾回放 ECB 生成事件实体）和 `EventDestroySystem`（帧末统一销毁全部事件实体） |
| `EventUtil.cs` / `EventEmitter.cs` | 发布入口封装，提供普通 `EntityManager` 版本和适合 Burst 高频路径的 ECB 单例版本 |
| 事件数据结构 | 非托管结构体（`unmanaged IComponentData`），例如 `DamageEvent { Value, Target, AttackType, IsCritical }` |
| `EventHandleSystemBase<T>` | 消费基类：每帧用 `EntityQuery` 查出所有 `T` 事件实体，拷贝到 `TempJob` 临时数组后逐个虚调用 `OnHandleEvent` |

### 概念逐项映射

| ProjectStorm（Unity DOTS） | Bevy 0.19 | 核心差异 |
|---|---|---|
| `struct DamageEvent : IComponentData` | `#[derive(Message)] struct DealDamage` | 都是值语义数据；DOTS 侧受限必须是非托管类型 |
| 往 ECB 记命令，回放点统一建实体 | `MessageWriter::write` 直接追加进 `Vec` | DOTS 先记录命令再回放生成实体；Bevy 直接写进缓冲列表 |
| `EventHandleSystemBase<T>`（每种事件写一个消费系统） | `MessageReader<T>`（一个系统可读多种消息，同一消息可被多个系统读） | 消费端组织形式不同，广播语义一致 |
| `EventDestroySystem` 销毁实体让消息过期 | 双缓冲交换，滑出两帧窗口自动淘汰 | 前者靠实体消失，后者靠游标和双缓冲 |
| 事件本身是一个 ECS 实体（占原型表槽位） | 普通 `Vec` 里的 `MessageInstance` | Bevy 没有创建/销毁实体的结构开销 |
| 在事件字段里带 `Target` + 消费者手工查 `Exists` / `HasComponent` | `EntityEvent` + `entity_observers` 哈希表直达目标实体 | 前者是带目标地址的广播数据，后者有真正的定向分发 |
| 无内置等价物 | `On<E>` 原地改事件、观察者运行条件、层级冒泡与截停 | Bevy 回调链表达力更强 |
| 无游标，靠“实体还活着 = 待处理” | `MessageCursor.last_message_count` | 下面细拆差异 |

### 三个本质差异

**1. 生效时机：ECB 因果链每多一跳就多延一帧，Bevy 给了“帧内零延迟”选项**

在 ProjectStorm 里，`HealthApplyDamageSystem` 处理完 `DamageEvent` 后发出的 `CharacterPropertyChangeEvent`，必须等到本帧末尾 `EventSpawnSystem` 回放 ECB 后才诞生，再等到下一帧才被下游消费——因果链每多传一跳就多延迟一帧。Bevy 的 `Message` 如果不手动排序也会最多延迟一帧，但 `Observer` 提供了同步递归选项，像“扣血 → 判死 → 立刻触发死亡事件 → 掉落结算”可以直接在同一次调用栈里一气呵成。

**2. 消费判定：靠“实体存不存在” vs 靠“读者私有游标”**

`EventHandleSystemBase` 隐含着一个脆协议：“事件实体还活着，就说明没处理过”。因此事件必须只活一帧，且所有消费者系统必须挤在同一帧内读完——漏了一帧就永久丢了；如果把事件实体寿命调长，又会导致没记状态的消费者反复重复处理同一条事件。

Bevy 把“我读到哪了”放进每个读者的私有游标里，消息有两帧容错窗口，读者晚一帧也不会丢，而且天然免疫重复消费。代价只是要求读者系统正常按帧运行，别连续多帧停摆。

**3. 消费端开销：托管数组拷贝加虚调用 vs 零分配切片迭代**

`EventHandleSystemBase` 继承自托管的 `SystemBase`，每帧做一次 `ToComponentDataArray(Allocator.TempJob)` 内存分配，再在托管循环里逐条虚调用 `OnHandleEvent`（写端进了 Burst，读端却没享受到 Burst）。Bevy 的 `reader.read()` 直接在连续内存切片上迭代，零分配、零虚调用，而且多个只读消费者自动多线程并行。

当然也要客观看到 DOTS 事件实体模式的独有优势：**事件本身就是标准 ECS 实体**，任何 Burst 作业和原生 `EntityQuery` 都能直接扫描、统计和过滤它；而 Bevy 的 `Messages` 是普通资源队列，不能直接当成实体参与组件查询。这是两套生态各自约束下的合理取舍。

### 共同的设计取舍

尽管实现不同，两套系统在四处核心设计判断上不谋而合：

- **默认广播而不是一对一路由**：一条事件可以同时被任意多个消费者独立消费，互不干扰。
- **发布者和消费者彻底解耦**：发布端只管发，不关心有没有人听，也不期待返回值。
- **定向靠字段承载**：事件里经常携带目标实体字段；哪怕 Bevy 提供了专门的 `EntityEvent` 实体定向派发，全局观察者依然可以监听全场的同类事件。
- **消费者里继续发新事件是常态**：无论在 DOTS 处理伤害时发属性变更，还是在 Bevy 观察者里再 `commands.trigger`，都是正常且常见的链式用法。

### 对 ProjectStorm 的三条反向借鉴

1. **给消费者补上“已读去重”或给事件打出生帧号**：只要消费者能区分新旧事件，事件实体的存活窗口就可以放宽到多帧，不用逼着所有消费系统死挤在同一帧顺序里。
2. **因果闭环不必强行全走异步事件**：对于必须同一帧内完成连锁反应的核心逻辑（比如伤害 → 死亡 → 掉落），可以在局部走同步回放 ECB，或直接拆成普通同步函数调用，省去跨帧延迟。
3. **消除消费端每帧分配与虚调用**：用 `SystemAPI.Query<RefRO<T>>().WithEntityAccess()` 直接遍历块内存，把数据计算部分抽成 `[BurstCompile]` 静态方法，就能省掉每帧的 `TempJob` 拷贝和托管虚调用开销。

## 实战选型建议

- **帧级“刚刚发生了什么”的流水通知**（伤害、拾取、分数变动、状态刷新）→ 用 **`Message`**，缓冲解耦、多方并行读取最稳妥。
- **“此刻必须立刻响应”的反应式逻辑**（组件增删初始化、鼠标点中具体物体、UI 沿层级冒泡并拦截）→ 用 **`Event + Observer`**，同步直达、支持原地修改事件和中途截停。

## 源码与参考索引

| 内容 | 源码或参考位置 |
|---|---|
| `Messages` 双缓冲、`write` / `update` | `crates/bevy_ecs/src/message/messages.rs` |
| `MessageCursor` 游标 | `crates/bevy_ecs/src/message/message_cursor.rs` |
| `MessageWriter` / `MessageMutator` | `crates/bevy_ecs/src/message/message_writer.rs`、`message_mutator.rs` |
| 每帧更新系统 | `crates/bevy_ecs/src/message/update.rs` |
| `Event` / `EntityEvent` 定义 | `crates/bevy_ecs/src/event/mod.rs` |
| 全局 / 实体 / 冒泡 / 生命周期触发器 | `crates/bevy_ecs/src/event/trigger.rs` |
| `Observer` 组件、执行器与注册表 | `crates/bevy_ecs/src/observer/distributed_storage.rs`、`runner.rs`、`centralized_storage.rs` |
| `On` 参数包装 | `crates/bevy_ecs/src/observer/system_param.rs` |
| 官方示例 | `examples/ecs/message.rs`、`examples/ecs/observers.rs`、`examples/ecs/observer_propagation.rs` |
| 相关笔记 | [System 参数与数据访问](System参数与数据访问.md)、[关系与层级：ChildOf、Children 与变换传播](关系与层级：ChildOf、Children与变换传播.md)、[实体写路径：Bundle、Commands 与 Query 改值](实体写路径：Bundle、Commands与Query改值.md) |

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
