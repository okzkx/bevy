# System 与调度 DSL：从 `add_systems` 到执行计划

写 Bevy 代码时，很快就会写出类似 `app.add_systems(Update, (a, b).chain())` 的语句。刚上手时往往有三个困惑：`add_systems` 收的两个参数（`ScheduleLabel` 和 `IntoScheduleConfigs`）到底是什么？为什么随便写个参数列表完全不同的普通 Rust 函数都能传进去，还能让调度器自动排先后和多线程并行？这套设计和 Unity / Unity DOTS 的系统调度又有什么区别？这篇文章把整条链路走一遍。

**核心判断：在 Bevy 里，注册系统只是把节点和依赖边记进调度图，真正的排序和并行计划要等到第一帧前才编译生成；两个系统能不能同时跑，完全由“手写的先后边”和“函数参数自动申报的数据读写冲突”共同决定。**

## 从 `add_systems` 到调度图：四步转发

先看 `App::add_systems` 的函数签名（位于 `crates/bevy_app/src/app.rs`）：

```rust
pub fn add_systems<M>(
    &mut self,
    schedule: impl ScheduleLabel,                         // 参数 1：装进哪张调度表
    systems: impl IntoScheduleConfigs<ScheduleSystem, M>, // 参数 2：要装哪些系统及配置
) -> &mut Self
```

调用它会连续向下转发四层：

| 步骤 | 所在方法 | 做的事情 |
|---|---|---|
| 1 | `App::add_systems` | 直接转发给主 `SubApp` |
| 2 | `Schedules::add_systems` | 按标签查找调度表；**如果这张调度表还不存在，就现场新建一张** |
| 3 | `Schedule::add_systems` | 调一行 `graph.process_configs(systems.into_configs(), false)` |
| 4 | `ScheduleGraph::process_configs` | 把传入的配置树展开成图里的节点和依赖边 |

这里有一个很关键的节奏设计：**登记节点是立刻做的，编译执行计划是偷懒推迟的**。调 `add_systems` 时只往图里记节点和边；直到这张调度表第一次真正运行时，才会做拓扑排序编译出扁平的执行计划，之后只有图结构变了才重新编译（很像图形 API 里先提交管线描述、首次使用时再编译链接）。

## `ScheduleLabel`：全局去重的调度表钥匙

`Update`、`FixedUpdate`、`Startup` 这些名字，本身都是最普通的空结构体，加上 `#[derive(ScheduleLabel)]` 而已。底层 trait 由 `define_label!` 宏生成：

```rust
pub trait ScheduleLabel: Send + Sync + Debug + DynEq + DynHash {
    fn dyn_clone(&self) -> Box<dyn ScheduleLabel>;
    fn intern(&self) -> Interned<dyn ScheduleLabel>; // 全局驻留去重
}
```

三个要点帮你记牢它：

- **`Schedules` 资源本质是一张哈希表**：`HashMap<InternedScheduleLabel, Schedule>`。
- **`Interned` 是全局唯一的共享指针**：同一种标签在整个进程里只驻留一份，之后的比较、哈希和拷贝全都退化成极快的指针操作，和 `Entity` 压成 64 位整数是一个优化思路。
- **标签集合完全开放**：任何第三方 crate 都能自己 derive 一个新的 `ScheduleLabel`，建出专属的调度阶段（例如官方 `RenderApp` 里的渲染调度标签就是单独定义的）。

拿 Unity 来类比，`ScheduleLabel` 就像 PlayerLoop 里的 `Update`、`FixedUpdate` 等阶段名，只不过 Bevy 允许你随时自定义新阶段。

## 运行时的 `System` 长什么样

传给 `add_systems` 的每个普通函数，最终都会被装进 `Box<dyn System<In = (), Out = ()>>`（类型别名 `ScheduleSystem`）。`System` trait 最核心的几个能力决定了整个调度器怎么工作：

- **`flags()` 三个关键标记**：`NON_SEND`（用了非线程安全资源，必须留在主线程）、`EXCLUSIVE`（借了 `&mut World`，独占执行）、`DEFERRED`（带了 `Commands` 这类延迟缓冲）。
- **`unsafe fn run_unsafe(input, UnsafeWorldCell)`**：真正跑系统逻辑的入口。它之所以标为 `unsafe`，是因为调用方必须保证不会和别的并行系统发生数据竞争——这个安全承诺正是由调度器靠依赖图和访问集来兜底的。
- **`initialize(&mut World) -> FilteredAccessSet`**：在首次运行前初始化系统，并返回本系统需要读哪些组件、写哪些资源的权限集合。
- **`apply_deferred` / `queue_deferred`**：把系统里积攒的 `Commands` 真正应用到 `World` 里。

普通函数被包装成的运行时对象叫 `FunctionSystem`：

```rust
pub struct FunctionSystem<Marker, In, Out, F> {
    func: F,
    state: Option<FunctionSystemState<F::Param>>, // 参数状态，刚创建时是 None
    system_meta: SystemMeta,                      // 名字、读写访问集、标志位
    // ...
}
```

它是**两段式构造**的：编译期先把函数包进 `FunctionSystem`，此时 `state` 还是空的；等真正进调度表调用 `initialize(world)` 时，才去构建依赖 `World` 的参数缓存（如 `Query` 状态和 `Local` 初始值）。拿 Unity DOTS 对比，DOTS 里需要你手写一个实现 `ISystem` 的结构体来存字段，而 Bevy 相当于**根据你的函数参数列表自动生成了这个结构体**。

## 调度 DSL 的本质：一棵配置树（`IntoScheduleConfigs`）

为什么 `add_systems` 既能收单个函数，又能收元组，还能链式写 `.after()`、`.in_set()`、`.run_if()`、`.chain()`？答案全在 `IntoScheduleConfigs` trait 里——它只有一个必需方法 `into_configs() -> ScheduleConfigs<T>`，其余链式方法全是给这棵树贴标签的语法糖。

`ScheduleConfigs` 就是一个简单的两叉树枚举：

```rust
pub enum ScheduleConfigs<T: Schedulable> {
    ScheduleConfig(ScheduleConfig<T>),               // 叶子：单个系统或系统集节点
    Configs {                                        // 分支：一组子树
        configs: Vec<ScheduleConfigs<T>>,
        collective_conditions: Vec<BoxedCondition>,  // 整组共享条件，每帧只评估一次
        metadata: Chain,                             // 记录这一组有没有调用 .chain()
    },
}
```

叶子节点 `ScheduleConfig` 里存着节点本身、图元信息 `GraphInfo`（所属系统集、`before` / `after` 边、歧义豁免记录）以及条件列表 `Vec<BoxedCondition>`。

### 五种输入都能转成这棵树

| 你的写法 | 走的 trait 实现 | 转换结果 |
|---|---|---|
| 裸函数 `a` | 函数通用实现 | 经 `IntoSystem` 装箱成单个叶子 |
| `BoxedSystem` | 直接包装 | 单个叶子 |
| `SomeSystemSet` | 系统集实现 | 系统集配置节点（常配合 `configure_sets` 使用） |
| 元组 `(a, b)` | 宏生成的 1~20 元元组实现 | 分支节点 `Configs { configs: vec![...] }` |
| 已配置树 `a.after(b)` | `ScheduleConfigs` 自身实现 | 继续挂属性并返回自身 |

正因为树可以嵌套，类似 `(a, (b, c).after(a))` 的多层写法才自然成立：每个元素各自转成子树，外层元组只是把它们装进一个分支节点。

### 常用配置方法各自改了什么

| 配置方法 | 底层实际动作 |
|---|---|
| `.in_set(S)` | 递归给树下每个叶子登记归属的系统集 `S` |
| `.before(S)` / `.after(S)` | 递归给树下每个叶子加上先后依赖边 |
| 单个系统 `.run_if(c)` | 把条件加进这个叶子的 `conditions` 列表 |
| 元组整体 `.run_if(c)` | 把条件放进分支的 `collective_conditions`——**每帧只评估一次，决定整组跑不跑** |
| `.distributive_run_if(c)` | 把条件克隆进每个叶子，每个系统跑之前各自评估一次 |
| `.chain()` | 只在分支元数据上打一个串联标记；真正给相邻子树连先后边发生在 `process_configs` 展开时 |
| `.ambiguous_with(S)` | 记录歧义豁免，告诉调度器“这两个系统谁先谁后无所谓，不用报警告” |
| `*_ignore_deferred` 系列 | 建立先后边时，不在中间自动插入 `ApplyDeferred` 同步点 |

顺带一提，运行条件本身也是一个迷你系统：`new_condition` 会把条件函数包装成 `Box<dyn ReadOnlySystem<In = (), Out = bool>>`，所以条件函数也能像普通系统一样拿 `Res`、`Query` 和 `Local`。

### 为什么 `.after(函数名)` 能直接用

你可能好奇：`.after(...)` 接收的是系统集（`SystemSet`），为什么直接塞一个函数名 `foo` 也能编译？因为 Bevy 为裸函数实现了 `IntoSystemSet`，会把它包成一个叫 `SystemTypeSet<F>` 的匿名系统集——**直接用这个函数的类型当集合身份**。同时每个系统在创建时，默认都会把自己归进“自己这个类型”的集合里，建图时就能按类型精准对上号。

### 元组写法 vs 分开多次调用 `add_systems`

判断要不要写元组，记住一条非常简单的标准：**配置写在元素里面，和分开多次 `add_systems` 完全等价；配置写在括号外面，才是元组独有的能力**。

- 元组默认是 `Chain::Unchained`（不连边）且没有共享条件，所以写 `add_systems(Update, (a.run_if(c1), b.run_if(c2)))` 时，展开后各叶子彼此独立，和调用两次 `add_systems` 没有任何区别。
- 只有当你把 `.run_if(c)`、`.chain()`、`.in_set(S)` 或 `.distributive_run_if(c)` 写在整个元组括号外面时，才真正用到了“整组共评条件”或“整组串联”的元组特性。
- 元组宏支持 1~20 个元素，超过 20 个时再嵌套一层元组即可；如果某个元素上面写了 `#[cfg(...)]` 被条件裁掉，元组的长度会自动缩减。

## 为什么随便一个函数都能传进去，还能按参数建图

“能收下任意参数签名的 Rust 函数，还能自动分析它读写了什么数据”，背后靠的是三个 Rust 编译期机制叠在一起：

1. **每个函数都有自己独一无二的零大小类型（ZST）**：`add_systems` 接收的是泛型参数 `impl IntoScheduleConfigs`，编译器会为每个传入的函数单独单态化出一份转换代码，不是动态反射，零运行时额外开销。
2. **用高阶 trait 约束从签名里提取参数列表**：`SystemParamFunction<Marker>` 利用宏生成的 0~16 元实现，通过 `for<'a> &'a mut F: FnMut(SystemParamItem<P1>, ...) -> Out` 这条约束反推出关联类型 `type Param = (P1, ..., Pn)`。这样一来，整个参数列表本身就成了一个可以在泛型里传递的类型；一旦传了没实现 `SystemParam` 的非法参数，约束不满足就会触发 `#[diagnostic::on_unimplemented]` 给出清晰的中文/英文报错提示。
3. **参数元组递归汇报数据读写集**：`(P1, ..., Pn)` 元组本身也实现了 `SystemParam`。初始化系统时，`init_state` 和 `init_access` 会逐个参数递归登记读写权限（`Res` 记只读、`ResMut` / `&mut` 记可写、`Query` 过滤器记只读原型、`Commands` 打上 `DEFERRED` 标志），最终汇总成这张系统的 `FilteredAccessSet`。

一句话总结分工：**函数参数自动申报“数据冲突面”，手写的 `.before` / `.after` 声明“顺序控制面”，两者合成完整的调度图**。至于签名里出现的泛型 `Marker`（如 `IsFunctionSystem`），则是用来区分不同 trait 实现家族防止重叠的 Rust 技巧（展开分析见 [开发工具与语法笔记](../../../docs/笔记/工程方法/开发工具与语法笔记.md)）。

## 建图、编译与多线程执行

第一帧开始前，调度表会执行一次 `build_schedule`，按固定五步把图编译成可执行计划：

1. **分析系统集层级图**：检查有没有循环嵌套，删掉多余的冗余边。
2. **分析依赖关系图**：检查 `.before` / `.after` 有没有连成死循环（成环直接报错）。
3. **展开系统集约束**：把贴在系统集上的先后顺序全部下发到集里的每一个具体系统上。
4. **自动插入命令同步点**：运行 `auto_insert_apply_deferred`，只要一个带 `Commands` 的系统连向后续系统，就在它们中间自动插一个 `ApplyDeferred` 同步点（除非用的是 `*_ignore_deferred`）。
5. **歧义检查与拓扑排序**：如果两个系统读写冲突却没指定谁先谁后，按设置发出警告或报错；最后通过拓扑排序整理成数组加依赖索引的扁平 `SystemSchedule`，遍历时对 CPU 缓存非常友好。

真正跑每一帧时，桌面原生环境默认使用多线程执行器 `MultiThreadedExecutor`：每帧维护一个“就绪集合”，只要一个系统的前置依赖全跑完了，且它的读写访问集和正在跑的系统不冲突，就立刻派给线程池并行执行。唯有 `Main` 总调度表自己用的是单线程执行器 `SingleThreadedExecutor`，因为它里面本来就只有 `Main::run_main` 这一个系统。

## 完整心智模型与 Unity DOTS 对照

把整帧调度里的四个容易混的角色一次对齐：

```text
一帧执行（app.update()）
│
├─ Main 总调度（只含 1 个系统 Main::run_main，单线程执行）
│    └─ 按顺序循环 try_run_schedule(label)：
│         第 1 帧启动阶段: PreStartup → Startup → PostStartup
│         每帧常规阶段:    First → PreUpdate → RunFixedMainLoop
│                          → Update → SpawnScene → PostUpdate → Last
│
└─ 每个标签去 Schedules 字典里查到对应的 Schedule 实例：
     ┌────────────────────────────────────────────────┐
     │ Schedule（例如 Update）                        │
     │  1. graph       节点和依赖边（add_systems 攒的）│
     │  2. executable  首帧编译好的扁平执行计划        │
     │  3. executor    执行策略（桌面默认多线程）       │
     └────────────────────────────────────────────────┘
```

分清这四个词就不会乱：`Schedules` 是字典，`ScheduleLabel` 是查字典的钥匙，`Schedule` 是单个阶段的容器（图 + 计划 + 执行器），`Executor` 才是真正干活跑系统的执行器。

### 和 Unity DOTS 的对照

其实 Unity DOTS 里几乎每个概念都有对应物，真正的分水岭不是“写类还是写函数”，而是**并行从哪来**：

| Unity DOTS | Bevy | 是否同构 |
|---|---|---|
| PlayerLoop 子系统 | `Schedule` | 对应 |
| `ComponentSystemGroup` | `Schedule` 内部的系统集与图结构 | 对应 |
| `ISystem` / `SystemBase` 类 | `FunctionSystem`（由函数签名自动生成） | 对应 |
| `[UpdateInGroup]` / `[UpdateBefore]` / `[UpdateAfter]` | `.in_set()` / `.before()` / `.after()` | 对应 |
| 组内默认顺序执行，要并行得手写 Job + Burst | 执行器按参数签名自动并行 | 核心差异 |

用一句话概括：**Bevy 把原本在 Job 层才有的自动并行，直接提到了 System 这一层**——多写清楚一点函数参数类型，换来了整个系统层的免锁自动并行。

### 什么时候能并行，什么时候必须串行

判定规则只有一条：**没有先后依赖边，且读写访问集不冲突，就能并行**。看三个直观例子：

```rust
// 例子 1：可以并行 —— 左边读 Time 写 Transform，右边只读 GameScore，完全不冲突
fn move_bodies(time: Res<Time>, mut q: Query<&mut Transform, With<Velocity>>) {}
fn update_score_ui(score: Res<GameScore>) {}

// 例子 2：只能串行，且顺序不确定 —— 两者都写 Health，未声明顺序时会触发歧义警告
fn apply_damage(mut q: Query<&mut Health>) {}
fn check_death(mut q: Query<&mut Health>) {}

// 例子 3：串行且顺序确定 —— 加上 a.after(b) 后，每帧固定先跑 b 再跑 a
fn a(mut q: Query<&mut Health>) {}
fn b(mut q: Query<&mut Health>) {}
```

另外有两种全局硬屏障会迫使全池等它跑完：一是借了 `&mut World` 的独占系统（它和谁都冲突），二是 `ApplyDeferred` 同步点（必须等队列里的增删实体命令全部生效，下游系统才看得见）。

这也解释了为什么 Bevy 故意**不按代码注册顺序执行系统**：在多线程并行世界里，给互不冲突的系统硬套注册顺序纯属浪费多核性能；而对有冲突的系统，调度器不敢替你瞎猜谁先谁后，必须由你明确写出来。

同时注意把两层并行区分开：这里讲的都是**单张 `Schedule` 内部的系统并行**；而官方 `RenderApp` 在独立线程画上一帧，属于 **`SubApp` 级别的跨帧并行**（详见 [SubApp 机制与取舍](SubApp机制与取舍.md)）。

## 写调度代码最容易踩的三个坑

`crates/bevy_ecs/src/schedule/config.rs` 的注释里专门提醒过这三个常见错误：

1. **`a.after(b)` 不会自动把 `b` 注册进调度表**：如果你忘了单独添加 `b`，这条依赖边就会悬空，起不到排序作用。
2. **跨调度表的排序约束会被静默忽略**：在 `Update` 里写 `.after(某个只在 FixedUpdate 里的系统)` 等于没写，不会报错也不会生效。
3. **元组里的书写顺序不等于运行顺序**：`(a, b, c)` 默认是并行无序的，需要依次执行必须显式加上 `.chain()`。

## 对自研渲染器的启发

Bevy“用参数类型声明读写能力 → 编译期/初始化期自动推导同步点”的思路，几乎可以直接搬进 Vulkan 渲染器的通道编排里：如果给每个渲染 Pass 设计类似 `Read<Texture>` / `Write<Texture>` 的资源声明，就能在组装渲染图时自动推导出图像布局转换和内存屏障（写后读自动插屏障、写后写自动排顺序），就像 Bevy 给 `Commands` 自动插 `ApplyDeferred` 一样，从源头减少手写 Vulkan 同步屏障漏写错写的风险。

## 相关阅读

- [System 参数与数据访问](System参数与数据访问.md)
- [数据层全景：World、Entity、Resource 与 Asset](数据层全景：World、Entity、Resource与Asset.md)
- [Bevy 结构笔记](../Bevy结构笔记.md)
- [SubApp 机制与取舍](SubApp机制与取舍.md)
- [开发工具与语法笔记](../../../docs/笔记/工程方法/开发工具与语法笔记.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
