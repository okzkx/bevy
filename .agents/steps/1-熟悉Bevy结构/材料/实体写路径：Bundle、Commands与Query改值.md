# 实体写路径：Bundle、Commands 与 Query 改值

在 Bevy 里往世界里放东西、改东西，日常会碰到三种写法：用 `Bundle` 和 `Commands::spawn` 创建实体、用 `&mut World` 独占系统直接操作，或者在 `Query<&mut T>` 里直接改字段。它们分别管什么？为什么有时候改完立刻能读到，有时候要等到后面才生效？这篇文章把修改 `World` 的两条核心路径彻底分清。

**核心判断：修改 `World` 里的数据只有两条路——改变“实体存不存在、身上有哪些组件”的结构路径（`Commands` / `Bundle`，默认延迟到同步点生效、会触发生命周期钩子），以及修改“已有组件里面的字段数值”的值路径（`Query<&mut T>`，原地立刻生效并自动标记变更）。**

## `Bundle`：实体出生时的静态组件清单

一句话记住它：**`Entity` 只是一个 8 字节编号，`Bundle`（组件包）就是实体出生时一次性声明好的一整组组件清单**。

### 类型层面：编译期就确定包含哪些组件

`Commands::spawn<T: Bundle>` 接收任意实现了 `Bundle` 的类型，这个 trait 的核心方法只有一个：

```rust
pub unsafe trait Bundle: DynamicBundle + Send + Sync + 'static {
    fn component_ids(
        components: &mut ComponentsRegistrator,
    ) -> impl Iterator<Item = ComponentId> + use<Self>;
}
```

也就是说，`Bundle` 的**类型本身**在编译期就完整携带了“里面有哪些组件”的清单，按固定顺序给出每个 `ComponentId`。使用规则很简单：

- **不能自己手写 `impl Bundle`**（它是 `unsafe trait`），只能通过 `#[derive(Bundle)]`（要求每个字段都是组件或另一个 `Bundle`）或直接写元组（tuple）。
- 任意单个 `Component` 本身就已经是 `Bundle`，所以 `commands.spawn(Health(100))` 可以直接传单组件。
- 元组最多支持 15 个元素，超过 15 个可以嵌套元组；空元组 `()` 是空组件包，常配合 `spawn_batch` 批量造空实体。

### 为什么需要 `Bundle`：一次直接放进正确的原型表

在 Bevy ECS 底层，拥有完全相同组件组合的实体会被集中存放在同一张 **archetype（原型表）** 里。如果先建一个空实体，再连续调 5 次 `insert` 加 5 个组件，这个实体就会被迫在不同的原型表之间来回搬家 5 次。

有了 `Bundle`，组件组合在编译期就已经确定，生成实体时直接找到（或建出）恰好拥有这些列的那张原型表，**一次写入到位**，把 N 次搬表折叠成 1 次。拿 Unity DOTS 类比，它相当于 `EntityManager.CreateEntity(entityArchetype)`，只不过 Bevy 自动从你的结构体或元组类型推导出了原型，不用手写原型描述。

### 两条使用红线

1. **`Bundle` 只是组件组合预设，不是行为或查询单位**：Bevy 源码注释明确告诫，不要把 `Bundle` 当成逻辑实体类别来用——引擎故意不提供“查询拥有某 `Bundle` 的实体”的 API，系统永远只按具体组件组合匹配。如果两个 `Bundle` 里都包含 `Health` 组件并先后插到同一个实体上，后插的会静默覆盖先插的。
2. **`Bundle` 同时也是批量移除单位**：调用 `entity_commands.remove::<PlayerBundle>()` 会把该组件包里包含的所有组件从实体上逐个清掉（即使实体当前只拥有其中一部分也能正常清理）。

顺便提醒 `Commands::spawn` 的延迟特性：调用 `spawn` 的当下，它会立刻从 `EntityAllocator` 预留出一个可用的 `Entity` 编号（`.id()` 马上就能用来建父子关系），但组件包本身会被移进命令队列，要等到下一个同步点才真正写进原型表；想当下立刻写入表里，要用独占世界的 `world.spawn`。

## `Commands`：普通系统修改世界结构的标准入口

为什么普通系统不能直接增删实体和组件？因为增删实体会改动原型表结构，需要独占的 `&mut World`；而普通系统为了能多线程并行，只能各自申请互不冲突的局部借用。`Commands` 就是解决这个矛盾的桥梁：系统运行期间只往自己的命令队列里写闭包，调度器等到安全同步点独占 `World` 时，再统一串行回放（同步点的三个具体时机见 [System 参数与数据访问](System参数与数据访问.md)）。

### 常用 API 按组速查

**队列级入口（`Commands` 本体）**：

| 功能分组 | 常用方法 |
|---|---|
| 创建与定位实体 | `spawn(bundle)`、`spawn_empty()`、`spawn_batch(iter)`、`entity(e)`、`get_entity(e)`（返回 `Result`） |
| 批量插入组件 | `insert_batch`、`insert_batch_if_new`、`try_insert_batch` |
| 全局资源 | `init_resource`、`insert_resource`、`insert_resource_if_neq`、`remove_resource` |
| 事件与消息 | `trigger(event)`、`add_observer(obs)`、`write_message(msg)` |
| 驱动子系统或调度 | `run_system(id)`、`run_system_cached(sys)`、`register_system`、`run_schedule(label)` |
| 自定义命令 | `queue(cmd)`、`queue_handled`、`queue_silenced`、`append` |

**单实体链式入口（`EntityCommands`）**：

- **增改组件**：`insert`（含 `_if` / `_if_new` / `_if_neq` 条件变体）、`try_insert`、`entry<T>()`（支持 `or_insert` / `or_default` / `and_modify` 写法）
- **移除与销毁**：`remove`、`try_remove`、`remove_by_id`、`remove_with_requires`、`retain`、`clear`、`despawn`、`try_despawn`
- **观察者与拷贝搬迁**：`observe`、`clone_and_spawn`（支持白名单/黑名单配置）、`clone_components`、`move_components`
- **关系挂载**：`add_related::<R>`、`insert_related`

### 错误处理与温和的 `try_` 系列

自定义或内置命令可以返回 `Result`：一旦失败，默认交给 `FallbackErrorHandler` 资源处理（默认行为是 panic，可全局替换）；也可以对单条命令用 `queue_handled` 指定专属处理器，或用 `queue_silenced` 忽略错误。

对于可能已经被其他系统提前销毁的实体，优先用 `try_insert` / `try_despawn` 系列——实体不存在时温和返回 `Err` 而不会把整个程序炸掉。

拿 Unity DOTS 类比，`Commands` 对应 `EntityCommandBuffer`（ECB），`ApplyDeferred` 对应回放点，调度表末尾对应帧边界强制提交，`commands.queue(|world| ...)` 相当于往 ECB 里塞入自定义命令。

## 不走 `Commands`：用独占系统立刻写入

普通系统里没有第二条修改世界结构的途径；如果你确实需要在同一个函数里“刚生成实体，下一行立刻读回它的组件”，可以把系统写成**独占系统（Exclusive System）**——只要函数参数里出现 `&mut World`，Bevy 就会自动把它识别成独占系统：

```rust
fn spawn_enemies_immediately(world: &mut World) {
    let e = world.spawn((Enemy, Health(50))).id(); // 立刻写进原型表，当场生效
    let hp = world.get::<Health>(e).unwrap();      // 下一行马上就能读到，无需等同步点
}
```

- **好处**：改动立刻生效可同步读回；很适合初始化、单元测试、程序化批量建关卡，或者在内部调 `world.run_schedule` 驱动别的调度；还可以搭配 `In<I>`、`Local<T>`、`&mut SystemState<P>` 使用。
- **代价**：独占系统与**所有其他系统互斥**，调度器必须在它前后把并行流水全部停下来等它单独跑完（就像 Unity DOTS 里回主线程直接调 `EntityManager`）。

在“普通 `Commands`”和“独占 `&mut World`”之间，还有三个好用的中间工具：

- **`ParallelCommands`**：配合 `Query::par_iter` 做多线程遍历时，给每个线程开一份局部命令队列，最后自动合并，不用退化成单线程独占系统。
- **`commands.queue(|world: &mut World| { ... })`**：在闭包里拿到完整的 `&mut World` 能力，但执行时机依然留在同步点，不破坏当前系统的并行性。
- **`Deferred<T>`**：底层自定义延迟缓冲原语，`Commands` 内部就是 `Deferred<CommandQueue>`，`Gizmos` 也采用了同一套模式。

选型原则很直接：**默认优先用 `mut commands: Commands` 保住多线程并行；只有在“非得当场写完当场读回”或“一次性批量程序化初始化”时，才付出独占系统的串行代价**。

## `Query` 改值：原地直接修改已有组件

如果实体已经存在、组件也已经挂在它身上，只是想改字段数值（比如扣血、移动位置），根本不需要动用 `Commands`——直接通过可变 `Query` 原地修改即可。

### 能不能改，完全由查询类型决定

```rust
fn read_only(q: Query<&Health>) {
    // 拿到 Ref<Health>，没有 DerefMut，编译期就禁止修改
}

fn writable(mut q: Query<&mut Health>) {
    for mut hp in &mut q {
        hp.0 -= 10; // 直接原地改值，立刻生效
    }
}
```

背后的类型机制非常干净：

- `&T` 产出的包装类型是 `Ref<T>`，只包着不可变引用 `&'w T`，没有实现 `DerefMut`，类型系统直接堵死在只读查询里偷改数据的可能。
- `&mut T` 产出的包装类型是 `Mut<T>`，实现了 `DerefMut`，解引用即可原地修改。
- **不可变组件例外**：有些组件（往往是由生命周期钩子负责维护一致性的底层组件）在定义时声明了 `Mutability = Immutable`。这类组件在编译期就禁止写 `&mut T` 查询，只能走 `insert` / `remove` 结构路径来更新，防止外部代码绕过钩子破坏不变量。

针对单个已知实体，还可以用 `q.get_mut(entity)`、`q.single_mut()`，或在查询元组里混用 `Option<&mut T>`。

### 自动变更检测与细粒度控制

通过 `Mut<T>` 做可变解引用时，Bevy 会自动把该组件的变更时间戳更新为当前逻辑时钟（tick）。下游系统写 `Query<&T, Changed<T>>` 就能精准筛出“刚刚改过值的实体”，相当于免费送了一套自动脏标记。

需要更精细控制时，`Mut<T>` 还提供了三个方法：

- `set_changed()`：手动标记为已变更；
- `set_if_neq(new_val)`：只有新值和旧值真的不相等时才写入并标脏，避免无意义的假变更；
- `bypass_change_detection()`：绕过变更检测直接改内存（仅在明确不想惊动下游时谨慎使用）。

## 两条写路径全面对比与选型

把全文内容收敛成一张对照表：

| 对比维度 | 结构路径（`Commands` / `spawn` / `insert` / `remove` / `despawn`） | 值路径（`Query<&mut T>` 原地写值） |
|---|---|---|
| 生效时机 | 延迟到同步点统一回放 | 立刻生效，同函数下一行就能读到 |
| 原型表影响 | 组件集合变化时会导致实体跨表搬家 | 留在原表原列，原地改写 |
| 钩子与观察者 | 触发 `on_insert`、`on_remove` 等生命周期钩子和观察者 | 不触发结构生命周期钩子 |
| 变更检测 | `insert` 会更新变更时间戳 | 可变解引用自动更新，可用 `set_if_neq` 或 `bypass` 精控 |
| 并行开销 | 系统运行期零 `World` 写访问，可完全并行 | `&mut T` 占用组件写锁，限制与其他写同组件系统的并行 |
| 失败处理 | 实体提前销毁时可能失效，靠 `try_` 系列兜底 | 借用安全在编译期保证 |
| Unity DOTS 对应 | 结构性修改（ECB / `EntityManager`） | 直接改组件数据字段 |

关于查询冲突还要记住两条规则：

- **同一个系统内部冲突**：如果同一个系统里的两个 `Query` 对同一种组件有重叠写权限（比如两个 `Query<&mut Transform>`），初始化时会直接触发 `B0001` 错误并 panic；用 `Without<...>` 把实体集合拆成互不相交的两块，或者放进 `ParamSet` 即可解决。
- **跨系统冲突**：不会报错，调度器只是把它们排成串行。因此**写权限本身就是一种并行性预算**——只需要读的组件尽量写 `&T`，别随手全写 `&mut T`。

最后看一个边界情况：对一个**已经拥有组件 `T`** 的实体调用 `commands.entity(e).insert(new_t)`，虽然它的组件集合没变、不会触发跨表搬家，但它依然走的是命令队列，而且会触发 `on_replace` 钩子。所以区分两条路径的标准不是“值有没有变”，而是**走了哪套机制**——凡是 `spawn` / `despawn` / `insert` / `remove` 都属于结构路径，凡是 `Query<&mut T>` 都属于值路径。

一句话决策口诀：**改已有组件的数值用 `Query<&mut T>`；增删实体或插拔组件用 `Commands`；非得当场写完立刻读回才用 `&mut World` 独占系统**。

## 相关阅读

- [System 参数与数据访问](System参数与数据访问.md)
- [System 与调度 DSL](System与调度DSL.md)
- [数据层全景：World、Entity、Resource 与 Asset](数据层全景：World、Entity、Resource与Asset.md)
- [关系与层级：ChildOf、Children 与变换传播](关系与层级：ChildOf、Children与变换传播.md)
- 官方参考示例：`examples/ecs/ecs_guide.rs`、`examples/ecs/one_shot_systems.rs`

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
