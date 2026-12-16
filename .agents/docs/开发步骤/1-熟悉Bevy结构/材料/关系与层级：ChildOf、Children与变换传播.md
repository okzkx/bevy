# 关系与层级：ChildOf、Children 与变换传播

在 Bevy 这种纯 ECS（实体组件系统）架构里，物体之间的父子层级是怎么表示的？它和 Unity ECS 里的 `Parent` / `Child` 有什么异同？为什么平时只改子实体身上的 `ChildOf`，父实体身上的 `Children` 就能自动保持一致？局部 `Transform` 又是怎么一路算出世界空间里的 `GlobalTransform` 的？这篇文章把层级存储和变换传播完整串起来。

**核心判断：Bevy 的父子层级由一对通用关系组件构成——挂在子实体上的 `ChildOf(Entity)` 是唯一真实来源，挂在父实体上的 `Children(Vec<Entity>)` 是自动维护的只读反向索引；而世界坐标传播只是搭在这套关系之上、挂在 `PostUpdate` 里的三条普通系统链，与层级存储本身完全解耦。**

## Bevy 的父子层级，和 Unity ECS 有多像

如果用过 Unity Entities（`com.unity.entities`），会发现 Bevy 的父子设计和它几乎一一对应——两边都是“子实体上放一个指向父的组件 + 父实体上放一个存所有子实体编号的集合组件”：

| 概念 | Unity Entities（DOTS） | Bevy 0.19 |
|---|---|---|
| 子指向父 | `Parent : IComponentData { Entity }`（挂在**子**实体上） | `ChildOf(Entity)`（挂在**子**实体上） |
| 父存子列表 | `Child : IBufferElementData`（动态缓冲，挂在**父**实体上） | `Children(Vec<Entity>)`（挂在**父**实体上） |
| 局部变换 | `LocalTransform` | `Transform` |
| 世界变换 | `LocalToWorld` | `GlobalTransform` |
| 变换传播系统 | `TransformSystemGroup`（如 `LocalToParentSystem`） | `PostUpdate` 中的三段系统链 |
| 单亲限制 | 有（每个实体只能有一个 `Parent`） | 有（每个实体只能有一个 `ChildOf`） |

在高度同构之外，有两个很重要的差异：

1. **谁来维护两边同步**：Unity ECS 里运行时动态改父子关系，往往需要手工同步或依赖烘焙流程；而 **Bevy 靠组件生命周期钩子自动维持双向一致**——你只需要修改子实体上的 `ChildOf`，父实体的 `Children` 会永远自动跟上。
2. **和传统 Unity `GameObject` 对比**：Unity 传统对象的层级直接写死在原生 `Transform` 上；而 Bevy 的层级是纯粹的 ECS 组件关系，变换传播只是挂在上面的普通系统——即使你把 `TransformPlugin` 禁掉，`ChildOf` 和 `Children` 层级照样可用。

顺便提醒一个命名变化：Unity 叫 `Parent`，早期 Bevy 也叫 `Parent`；从 Bevy 0.16 起改名为 `ChildOf`（文档里保留了 `Parent` 别名），这样读起来“这个实体是谁的孩子”更符合它实际挂在**子实体**身上的事实。

## `ChildOf` 和 `Children` 的分工

这一对组件在职责上分得很清楚：

- **`ChildOf` 是唯一真实来源**：定义是 `pub struct ChildOf(#[entities] pub Entity)`。因为一个实体只能挂一份同类型组件，它天然保证了单亲约束，让层级永远是一棵树而不是多父节点图（DAG）。只要想改父子关系，永远改这一侧。
- **`Children` 是反向只读索引**：定义是 `pub struct Children(Vec<Entity>)`，里面的 `Vec` 是私有的，编译期就禁止用户直接增删元素导致两边对不上。它对外只提供 `iter`、`len` 和 `Deref<[Entity]>`，以及 `swap` / `sort_by` 这两个专门用来调整同级排列顺序（例如 UI 或渲染排序）的安全方法。
- **为什么要两边各存一份**：修改“子 → 父”只需要一次 O(1) 操作；但如果只有 `ChildOf`、没有 `Children`，每查一次“某个父物体底下有哪些孩子”就得全库扫描所有实体的 `ChildOf`。用写入时多维护一份索引，换取读取子列表的 O(1) 零扫描——这和 Unity ECS 设计 `Child` 动态缓冲的动机完全一致。
- **级联生命周期（`linked_spawn`）**：`Children` 声明了 `linked_spawn` 属性，意味着销毁父实体时会连锁销毁全部子孙，同时深拷贝父实体时也会连带拷贝整棵子树。

值得一提的是，这套机制并不只服务于父子层级，而是 Bevy 通用的 **Relationship（关系）框架**。它甚至支持一对一关系（在目标组件里只放单个 `Entity` 字段，新关联会自动顶掉旧关联），任何业务关系（例如 `Likes` / `LikedBy`）写三行 derive 宏就能复用整套双向维护能力。

## 自动保持双向一致：四个生命周期钩子

`ChildOf` 上标记了 `#[relationship(relationship_target = Children)]`，`Children` 上标记了 `#[relationship_target(relationship = ChildOf, linked_spawn)]`。派生宏会自动把四个生命周期钩子注册进 ECS（位于 `crates/bevy_ecs/src/relationship/mod.rs`）：

1. **给子实体插入 `ChildOf(parent)` → 立刻触发 `Relationship::on_insert`**：
   - 检查是否指向自己：如果自指，打警告并自动移除（除非显式标了 `allow_self_referential`）。
   - 检查父实体是否还活着：如果目标已经销毁，打警告并自动移除 `ChildOf`，防止留下悬空引用。
   - 若是一对一关系，自动拆掉旧来源的关联。
   - 给父实体的 `Children` 追加自己（如果父实体还没有 `Children` 组件，就自动新建一个）。钩子本身在插入当下同步触发，对父侧的改动会在同一次命令刷新内生效。
2. **移除、替换或销毁子实体的 `ChildOf` → 触发 `Relationship::on_discard`**：
   - 把自己从旧父实体的 `Children` 列表里摘掉。
   - 如果旧父实体的列表空了，就排队移除它的 `Children` 组件；真正执行移除前会再检查一次列表是否依然为空，防止“同一帧先摘掉又立刻挂回同一个父实体”时发生误删。
3. **移除父实体的 `Children` 或销毁父实体 → 触发 `RelationshipTarget::on_discard`**：
   - 给列表里的每个子实体排队移除 `ChildOf`，从反方向保证不会留下指向无效父节点的孤立引用。
4. **销毁父实体（启用了 `LINKED_SPAWN`）→ 触发 `RelationshipTarget::on_despawn`**：
   - 给每个子实体排队执行 `try_despawn`，子实体被销毁时再继续把它的孩子排进命令队列。这种靠命令队列逐层扩散的方式代替了函数调用栈递归，哪怕树很深也不会栈溢出。

日常使用时记住两条经验：

- **永远不要试图绕过钩子直接篡改 `Children`**（底层虽然留了 `collection_mut_risky` 和 `RelationshipHookMode::Skip`，但那是给框架内部做实体克隆、数据搬运用的逃生门）。
- **正常 API 不会造出环状或双亲畸形树**；但如果用 `unsafe` 强行改坏了层级，后面的变换传播系统会在运行时直接触发断言 panic。

## 常用增删改查 API 速查

### 修改层级的常用入口

`EntityCommands` 和 `EntityWorldMut` 提供了完全对称的一套方法（位于 `crates/bevy_ecs/src/hierarchy.rs`）：

| 使用意图 | 对应方法 |
|---|---|
| 生成时直接嵌套建子树 | `.with_children(\|parent\| { parent.spawn(...); })`，或声明式宏 `children![...]`（可直接放进组件包一次成树） |
| 给已有父实体挂新子实体 | `add_child` / `add_children` |
| 插入到指定下标（控制同级顺序） | `insert_child(index, child)` / `insert_children(index, &[...])` |
| 断绝父子关系但不销毁子实体 | `detach_child` / `detach_children` / `detach_all_children`（0.19 从旧名 `remove_*` 改过来，避免被误会成销毁实体） |
| 整批替换子列表 | `replace_children` / `replace_children_with_difference`（后者允许调用方直接提供“移除/保留/新增”三组差异，减少开销并在调试模式下校验不变量） |
| 只调整同级排列顺序 | `Children::swap` / `Children::sort_by` |

**销毁实体时最容易踩的坑**：

- `despawn(parent)` 会**连同全部子孙一起递归销毁**；
- `despawn(child)` 只销毁这个子实体，并自动把它从父实体的 `Children` 里摘掉；
- 如果只想“删掉父实体、保留所有子实体”，务必先调 `detach_all_children()`，再 `despawn(parent)`。

### 查询与遍历层级

- **直接查组件**：`Query<&ChildOf>` 拿父实体，`Query<&Children>` 拿子列表，`With<ChildOf>` 筛选所有非根节点。
- **使用 `Query` 关系遍历方法**（适用于任何关系组件，不限于 `ChildOf`）：`related<R>(e)`、`relationship_sources<S>(e)`、`root_ancestor<R>(e)`、`iter_ancestors`、`iter_descendants`、`iter_descendants_depth_first`、`iter_leaves`、`iter_siblings`。
- **注意两点**：这些遍历方法全部假设结构是无环的树（有环会死循环）；并且遍历拿到的是子孙的 `Entity` 编号，想改它们的组件数据，仍需再拿编号去 `transform_query.get_mut(child)` 里取。

如果遇到“同一帧刚移动或刚重挂父节点，马上就要读最新世界坐标、等不及 `PostUpdate`”的特殊场景，可以使用 `bevy_transform` 提供的 `TransformHelper::compute_global_transform` 和 `propagate_transforms_for<F>` 按需现算。

## 变换传播：`PostUpdate` 里的三段系统链

`TransformPlugin` 会把同一条三系统链分别挂在 `PostStartup`（保证第一帧世界坐标就是对的）和每帧的 `PostUpdate` 里（位于 `crates/bevy_transform/src/systems.rs`）：

```text
mark_dirty_trees  ──▶  propagate_parent_transforms  ──▶  sync_simple_transforms
 （沿祖先标脏子树）        （从根向下并发算世界矩阵）        （同步无父子的散实体和刚脱父的实体）
```

拆开看每一步都在做什么优化：

1. **`mark_dirty_trees`（大场景静态子树优化）**：
   - 扫描 `Changed<Transform>`、`Changed<ChildOf>`、`Added<GlobalTransform>` 以及 `RemovedComponents<ChildOf>` 的实体，沿着父链一路往上把祖先的 `TransformTreeChanged` 标记设为已变更。
   - 多线程版共享一个原子位图（atomic bitset，按实体下标记录是否标记过）：不同线程往上爬时，只要撞见已经被标记过的祖先就立刻停下，避免重复遍历同一棵子树。
   - 这项优化由 `StaticTransformOptimizations` 资源控制，**默认开启（`Enabled`）**，专为大世界里绝大多数物体静止不动、只有少数物体移动的场景设计。
2. **`propagate_parent_transforms`（并行计算 `GlobalTransform`）**：
   - 从所有根节点（`Without<ChildOf>`）出发并行遍历：根节点的 `GlobalTransform` 直接等于它的局部 `Transform`，然后向下逐层计算 `GlobalTransform = parent_global.mul_transform(local)`。
   - 遍历 `Children` 时会双向断言 `child_of.parent() == 当前实体`，一旦出现环或双亲畸形树立刻 panic。
   - 并行调度采用工作窃取式队列（每批 chunk 大小 512，单次最大深度 10,000；根节点先只展开一层，防止单条线程独占一棵极深的树）。
   - **关键细节 `set_if_neq`**：算出来的新世界矩阵如果和旧值相等就不写入，避免污染 `Changed<GlobalTransform>`。这样下游依靠 `Changed<GlobalTransform>` 做增量上传的系统，完全不会收到静态物体的假变更通知。
3. **`sync_simple_transforms`（处理散实体与刚脱离父节点的实体）**：
   - 对完全不在层级里的独立实体（`Without<ChildOf>` 且 `Without<Children>`），直接算 `GlobalTransform::from(Transform)`；同时补算本帧刚移除 `ChildOf` 的实体，确保脱离父节点当帧世界坐标也能立刻刷新。

整帧顺序连起来就是：`Update` 里业务代码改局部 `Transform` → `PostUpdate` 里变换传播算出 `GlobalTransform` → 渲染采集直接读取同一帧最新的 `GlobalTransform`。

## 延伸机制：可见性传播、子树克隆与 `B0004` 警告

- **可见性传播复用同一棵树**：`InheritedVisibility` 的传播系统同样顺着 `ChildOf` / `Children` 向下算。
- **子树深拷贝**：`EntityCloner` 结合 `linked_cloning` 和 `LINKED_SPAWN` 实现整棵子树拷贝，BSN 场景实例化就是走的这条链路（详见 [BSN 场景语法与 Unity 场景对比](BSN场景语法与Unity场景对比.md)）。
- **防漏挂组件的 `B0004` 警告**：`TransformPlugin` 顺带挂了 `ValidateParentHasComponentPlugin<GlobalTransform>`。它用一个 `Insert` 观察者检查“子实体有 `GlobalTransform`，但父实体没有”的情况，发一条 `Message` 推迟到 `Last` 阶段再次复查，如果还缺就发出 `B0004` 警告（提醒你父实体缺 `GlobalTransform` 会导致子实体断掉传播）。这个小插件正好把 [事件系统全景](事件系统全景：Message队列与Observer回调.md) 里讲的 `Observer` 和 `Message` 两套机制组合用到了一起。

## 性能注意点与对本项目的实用结论

使用层级时有几项性能开销心里要有数：

- 往 `Children` 中间频繁插入或删除元素的复杂度是 O(子节点数)，批量重排应优先使用 `replace_children_with_difference`。
- `mark_dirty_trees` 每次变更都要沿父链向上爬到根：在静态物体占大头的大世界里收益极高；但如果全场几乎每个物体每帧都在动，反而多了一层标记开销，可以把 `StaticTransformOptimizations` 切到 `Disabled`。
- 层级越深，每帧乘法和查询次数越多；对于大场景里的静态建筑或车辆组件，把静态子网格合并成整体比维护几层深树划算得多。
- `ChildOf` 只能表达单亲树，不要试图拿它强行拼“一份数据被多个父节点共享”的多父图——共享几何或配置应该走 `Handle` 资产句柄或场景模板。

落到我们的自研渲染器项目里，结论非常直接：

1. **渲染取数直接读 `GlobalTransform`**：glTF 加载出来的实体树会自动经过 `TransformPlugin` 传播，渲染采集只需 `Query<(&Mesh3d, &GlobalTransform)>`，绝对不要自己手动乘父矩阵。
2. **`Changed<GlobalTransform>` 可以放心拿来驱动增量上传**：因为底层用了 `set_if_neq` 保护，静态物体不会出现假变更，重挂载父节点时 `Changed<ChildOf>` 也会正确触发重新传播。
3. **宿主壳里开箱即用**：`TransformPlugin` 是纯数据插件，禁掉 `RenderPlugin` 后它照常运行。

## 延伸思考：为什么 Unity ECS 用 `DynamicBuffer`，不像 Bevy 直接放 `Vec`？

先纠正一个常见误解：Bevy 的 `Children(Vec<Entity>)` 并不是把所有子实体数组直接塞进组件表里——组件槽位里只占 24 字节的 `(ptr, len, cap)` 头部，真正的子实体数组在 Rust 堆上。所以两边真正的差别不是“用不用堆”，而是**堆内存归谁管、小数组能不能内联进原型块（chunk），以及语言能不能安全转移堆所有权**。

Unity ECS 不用现成的 `List<T>`，是被 C# 的三个硬约束逼出来的：

1. **要彻底甩开垃圾回收（GC）**：DOTS 最大的目标就是让热数据离开托管堆，把托管 `List<T>` 塞进组件等于又把 GC 请回来了。
2. **Burst 编译器限制**：Burst 只能处理非托管内存，托管引用根本进不了 Burst 编译的高性能作业。
3. **Job 多线程安全检查**：DOTS 靠声明式的 `BufferTypeHandle` 在原生指针上做并发读写别名检测，托管集合挂不上去。

那为什么 Unity 不自己写一个“非托管版 `List`”塞进组件？根源在于 **C# 没有 Rust 的所有权和移动语义**：

- 在 Rust 里，给实体增删组件导致搬换原型表时，底层只是把 24 字节的 `Vec` 头部浅拷贝过去并把旧槽位作废——堆上的数组块原地不动、不会重复释放，也没有悬空别名，既安全又快。
- 在 C# 里没有“所有权转移（move）”的概念，复制引用就会产生两个共享别名，只能深拷贝或由框架统一托管内存。因此 Unity 选择把可变长列表做成 **`DynamicBuffer`**：通过 `[InternalBufferCapacity]` 在 16KB 的原型块里直接内联一小段空间，装不下时再溢出到统一管理的非托管堆，由 ECS 内存管理器统一回收。

两套方案各有得失：

| 对比维度 | Unity `DynamicBuffer` | Bevy `Children(Vec<Entity>)` |
|---|---|---|
| 小列表遍历局部性 | 直接内联在 16KB 原型块里，顺序扫描零指针跳转 | 每个实体多一次堆指针跳转，堆块分布较散 |
| 可存元素类型 | 只能放非托管（`unmanaged`）值类型 | 任意合法 Rust 类型都可以 |
| 容量控制 | 需要开发者关心内联容量和跨块搬迁 | 对业务透明，`Vec` 自动扩容 |
| 多线程安全保证 | 靠 Job 安全系统和句柄声明纪律 | 靠 Rust 借用检查在编译期兜底 |
| 防失同步 | 读写需经 `GetBuffer` 纳入安全系统 | 字段私有，编译期直接禁止乱改 |

有意思的是，Bevy 并没有把底层容器写死成 `Vec`：`RelationshipSourceCollection` trait 同样提供了 `SmallVec`（支持栈/组件内联，不走堆分配）、`EntityHashSet` 和一对一 `Entity` 等多种后端，`Vec` 只是 `Children` 选的默认实现。如果将来真遇到“遍历大量短子列表成为缓存瓶颈”的场景，Bevy 这边同样可以换成内联后端拿到类似的局部性收益。

## 相关阅读

- [事件系统全景：Message 队列与 Observer 回调](事件系统全景：Message队列与Observer回调.md)
- [BSN 场景语法与 Unity 场景对比](BSN场景语法与Unity场景对比.md)
- [glTF 加载链路：从磁盘到 Mesh3d](glTF加载链路：从磁盘到Mesh3d.md)
- [实体写路径：Bundle、Commands 与 Query 改值](实体写路径：Bundle、Commands与Query改值.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
