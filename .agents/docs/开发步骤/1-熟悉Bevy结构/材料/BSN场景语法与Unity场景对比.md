# BSN 场景语法与 Unity 场景对比

翻开 Bevy 0.19 官方示例 `examples/3d/3d_scene.rs`，整个程序只有短短几十行，靠一个 `bsn_list!` 宏就把地板、方块、点光源和相机全建出来了。刚看到这套写法时，很容易冒出一串问题：BSN 到底是一种新的场景文件格式，还是 Rust 宏语法？它底层怎么把组件放进 `World`？和直接写 `Commands.spawn` 有什么区别？跟 Unity 的 `.unity` 场景文件又有什么本质不同？这篇文章逐一拆开讲清楚。

**核心判断：在 Bevy 0.19 里，BSN（Bevy Scene Notation）是一套给人手写场景的编译期宏语法，而不是已经落盘的外部场景文件格式；它用延迟求值的模板和字段级补丁，把场景组合、默认值省略和资产自动加载收进同一套声明式代码里。**

## BSN 要解决哪三个问题

`crates/bevy_scene/src/lib.rs` 开头把任何场景系统都绕不开的三个难题写得很明白，BSN 的全部设计都围绕它们展开：

1. **组合复用（Composability）**：能用小场景拼出大场景，不重复拷贝共享配置——BSN 靠“场景函数互相包含 + 叠加补丁”解决。
2. **字段级覆盖（Granular overrides）**：复用一个现成场景时，只想改其中某一个字段（例如只改按钮宽度或灯光是否开阴影），不想把整个组件所有字段重抄一遍——BSN 靠补丁合并（patching）解决。
3. **资产自动集成（Asset integration）**：在场景里引用网格或贴图时，不用在每层函数参数里手动传 `AssetServer` 和 `Handle`——BSN 靠 `HandleTemplate` 在生成阶段自动解析路径或注册内联资产。

这里先点明它和 Unity 最根本的立场差异：Unity 的 `.unity` YAML 文件是编辑器**序列化出来的存档**（正常人不会手写它），而 BSN 是**设计给程序员直接手写的源码**。官方规划的 `.bsn` 外部磁盘文件格式在 0.19 尚未发布（底层架构已就绪，后面会展开）。

## 底层设计：三层类型与两段式执行

### 三个核心类型

BSN 用三个类型把“怎么描述场景”和“怎么把场景生成进 World”分开：

| 类型 | 职责 | 直观理解 |
|---|---|---|
| `Scene`（trait） | 描述**单个根实体**以及它的组件和子树 | 类似 Unity 里一个带组件和子节点的 GameObject |
| `SceneList`（trait） | 描述**一组平级的根实体**，每一项生成一个实体 | 类似场景层级最顶层并排摆着的多个根物体 |
| `ResolvedScene` | 所有补丁归并完成、可以直接拿去生成的中间产物 | 包含整理好的组件模板、关系子树、缓存引用和实体名映射表 |

官方源码注释给了一个很直白的类比：`Scene` 之于 `Entity`，就像 `SceneList` 之于 `Vec<Entity>`。故意拆成两个 trait，是因为“场景缓存”只对单个根实体有明确意义。

### Template：延迟到生成时才干活的组件构造器

`Template`（模板，定义在 `bevy_ecs/src/template.rs`）不是代码生成模板，而是一个**延迟求值的组件构造器**：

```rust
pub trait Template {
    type Output;
    fn build_template(&self, context: &mut TemplateContext) -> Result<Self::Output>;
    fn clone_template(&self) -> Self; // 支撑缓存与写时复制（CoW）
}
```

它在真正往 `World` 里生成实体时才会拿到 `TemplateContext`（里面可以访问 `World`、资产系统、实体引用表），再把最终组件值构造出来。

为了让普通组件零成本接入，Bevy 写了两条通用实现（blanket impl）：

- 凡是实现了 `Clone + Default` 的类型，自动实现 `Template`；
- 凡是实现了 `Clone + Default` 的类型，自动实现 `FromTemplate`（用来声明该类型的标准模板是谁）。

所以绝大多数普通组件只要派生 `Default + Clone`，直接就能写进 `bsn!`。而那些必须依赖 `World` 上下文才能构造出来的类型，则会专门手写 `FromTemplate` 和对应的专用 `Template`，最常见的有两个：

- **`Handle<T>` 对应 `HandleTemplate<T>`**：支持“路径字符串 / 已有句柄 / 内联资产值”三种来源。
- **`Entity` 对应 `EntityTemplate`**：用来把场景里的 `#Name` 命名引用，在生成阶段解析成真正的 `Entity` 编号。

注意一个小细节：如果一个自定义组件需要手写或派生 `FromTemplate`，就不能同时和 `Default` 一起靠通用实现自动适配（会产生 trait 实现冲突）；使用 `#[derive(FromTemplate)]` 时，宏会自动生成一个伴生结构体 `YourTypeTemplate`（自动实现 `Default`）来充当字段默认值的载体。

### 两段式执行：先归并（resolve），再生成（spawn）

把一段 `bsn!` 代码变成 `World` 里的真实实体，固定走两步：

```text
bsn! 宏展开得到的一组 Scene 对象（编译期生成的纯 Rust 代码）
   │  第一步：Scene::resolve() —— 把多个场景的字段补丁按书写顺序合并进 ResolvedScene
   ▼
ResolvedScene { component_templates, bundle_templates, related, cached, entity_references }
   │  第二步：ResolvedSceneRoot::spawn / apply
   ▼
逐个调用 template.build_template(&TemplateContext) → 把构造出的组件写入实体
   └─ 递归生成 related（如 Children）子场景，并自动连上 ChildOf 等关系组件
```

这个两段式流程有三个值得记住的细节：

- **解析可能失败，生成失败会自动回滚**：如果在 `resolve` 阶段发现依赖的外部场景或资产还没加载好，会返回 `MissingSceneDependency` 错误；如果在 `spawn` 阶段中途出错，框架会自动销毁已经建了一半的实体，避免在 `World` 里留下残缺数据。
- **补丁按顺序逐字段叠加**：`ResolvedScene` 会调用 `get_or_insert_template::<T>` 取出（或初始化）对应组件的模板，再把新补丁里写明的字段覆盖上去，没写明的字段保持原样。
- **`#Name` 实体引用按宏调用位置划分作用域**：解析表 `SceneEntityReferences` 用“宏调用点的 `(file, line, column)` + 名字”作为键。也就是说，同一次 `bsn_list!` 调用里的所有根实体和子实体共享同一个名字作用域，兄弟节点之间可以直接互相引用，且不会和别处的同名标签打架。

## 逐行拆解 `3d_scene.rs`

看一遍官方示例源码，每一行语法都能直接对上刚才讲的底层机制：

```rust
fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, scene.spawn()) // 把场景函数直接包成一个 Startup 系统
        .run();
}

fn scene() -> impl SceneList {
    bsn_list! [
        (#CircularBase  Mesh3d(asset_value(Circle::new(4.0)))
                        MeshMaterial3d::<StandardMaterial>(asset_value(Color::WHITE))
                        Transform::from_rotation(Quat::from_rotation_x(-FRAC_PI_2))),
        (#Cube          Mesh3d(asset_value(Cuboid::new(1.0, 1.0, 1.0)))
                        MeshMaterial3d::<StandardMaterial>(asset_value(Color::srgb_u8(124, 144, 255)))
                        Transform::from_xyz(0.0, 0.5, 0.0)),
        (PointLight { shadow_maps_enabled: true }
                        Transform::from_xyz(4.0, 8.0, 4.0)),
        (Camera3d       template_value(Transform::from_xyz(-2.5, 4.5, 9.0).looking_at(Vec3::ZERO, Vec3::Y)))
    ]
}
```

逐条对照它们各自触发了什么机制：

| 写法 | 实际效果与机制 |
|---|---|
| `bsn_list! [ (...), (...) ]` | 逗号分隔的是各自独立的根实体；圆括号内用空格分隔的是挂在同一个实体上的多个组件 |
| `#CircularBase` | 给实体插入 `Name("CircularBase")` 组件，同时在当前作用域注册可被引用的名字 |
| `asset_value(Circle::new(4.0))` | 内联资产（`HandleTemplate::Value`）：第一次生成时自动调用 `Assets::<Mesh>::add` 注册成资产并拿到句柄，之后缓存复用 |
| `Mesh3d(asset_value(...))` | `Mesh3d` 派生了 `FromTemplate`，其 `Handle<Mesh>` 字段自动对应 `HandleTemplate<Mesh>`；`Circle` 实现了 `Into<Mesh>` 自动转换 |
| `asset_value(Color::WHITE)` | `Color` 实现了 `Into<StandardMaterial>`，经由 `asset_value` 的泛型转换自动生成材质资产 |
| `PointLight { shadow_maps_enabled: true }` | 字段级补丁：只打开阴影开关，亮度、半径等其余字段全部沿用默认值 |
| `Camera3d` | 只写组件名不写字段，代表整块组件全部采用默认值 |
| `template_value(transform)` | 已经提前算好的普通 Rust 组件值不能直接裸放进 `bsn!`，包一层 `template_value` 表示用这个值做全量覆盖 |
| `scene.spawn()` | 借助 `SpawnListSystem`，把 `fn() -> impl SceneList` 包装成一个 `FnMut(&mut World)` 系统，启动时运行一次 `world.spawn_scene_list(self())` |

读这段代码时有两个细节容易忽略：

1. **为什么 `Startup` 里立即生成不会报错**：因为这四个实体用到的全是 `asset_value` 内联资产，不需要从磁盘异步读取外部文件，同步执行就能成功。如果里面换成了 `"player.png"` 这种磁盘路径，立即生成可能会因为文件尚未读完而报错，这时需要改用排队生成。
2. **示例里的 `#Name` 只是给实体起名字方便调试**：它真正发挥威力的场景是实体互引，比如在某个支持 `FromTemplate` 的组件里写 `Link(#Right)`，生成时会自动把 `#Right` 解析成那个兄弟实体的 `Entity` 编号。

## 日常怎么用：API、语法与选型

### 立即生成 vs 排队生成

BSN 在 `World`、`Commands` 和单个实体上都提供了“立即”和“排队”两套入口：

| 调用入口 | 立即执行（immediate） | 排队等待（queued） |
|---|---|---|
| `World` | `spawn_scene` / `spawn_scene_list` | `queue_spawn_scene` / `queue_spawn_scene_list` |
| `Commands` | `spawn_scene`（在命令同步点执行） | `queue_spawn_scene` |
| 已有实体 | `apply_scene`（把场景补丁叠到已有实体上） | `queue_spawn_related_scenes::<Children>`（生成为指定关系的子节点） |

两者的差别很明确：

- **立即执行**：当场解析并生成实体，只要有任何外部依赖资产还没加载完就直接报错。
- **排队等待**：把场景打包存成 `ScenePatch` 资产并登记依赖，等所有依赖都触发 `AssetEvent::LoadedWithDependencies` 后，在每帧 `Update` 和 `PostUpdate` 之间的 **`SpawnScene` 调度阶段**统一落地。

顺便一提，`ScenePlugin::build` 负责注册 `QueuedScenes`、`WaitingScenes` 资源，`ScenePatch` / `SceneListPatch` 资产类型，以及 `SpawnScene` 里的 `(resolve_scene_patches, spawn_queued).chain()`。整个 `bevy_scene` crate 完全不依赖 `bevy_render`，是个纯数据模块。

### 常用语法速查

| 前缀 | 示例 | 作用 |
|---|---|---|
| （无） | `Comp` / `Comp(v)` / `Comp { f: v }` | 插入组件，未写出的字段保留默认值（补丁语义） |
| `:` | `:scene()` / `:"a.bsn"` | 引入带写时复制（CoW）缓存的场景（须写在最前面；函数场景缓存目前未实现） |
| `#` | `#Player` | 给实体命名并在当前作用域注册可引用标签 |
| `@` | `@MySceneComp { @prop: 1, field: 2 }` | `SceneComponent`：把组件和它自带的场景一起生成；`@prop` 是传给场景函数的参数，普通字段赋给组件自身 |
| `~` | `~MyTemplate { ... }` | 直接指定自定义 `Template` 类型，绕过默认的 `FromTemplate` 映射 |
| `on()` | `on(\|e: On<Damage>\| { ... })` | 给该实体挂上实体级观察者回调 |
| `Children [...]` | 关系子列表 | 不仅限于 `Children`，任何实现了 `RelationshipTarget` 的关系组件都能这样内联写子项 |
| `{expr}` | Rust 表达式 | 嵌入任意动态计算的值、子 `Scene` 或 `SceneList` |

自定义组件想放进 `bsn!`，门槛很低：**优先派生 `Default + Clone`，有特殊需求再派生 `FromTemplate`**。如果是枚举组件，可以配合 `VariantDefaults` 给每个枚举分支提供默认值，补丁可以切换分支并合并字段。

### SceneComponent：把组件和它的配套子树绑在一起

`SceneComponent` 把一个组件（`Component + FromTemplate`）、初始化参数 `Props` 和一段 `fn scene(props) -> impl Scene` 绑定在一起。通过 `@Player { score: 0 }` 生成时，组件本身和它的整棵配套子树会一起进场，业务系统只要查到 `Player` 组件，就能放心假设配套结构都在。

它和 Bevy 另一个特性 **Required Components（必选组件）** 各有分工：

- **Required Components**：扁平、即时、不能做字段级补丁，但无论用什么方式插入组件都会自动补齐，适合纯平铺的默认组件依赖。
- **SceneComponent**：支持父子层级、支持异步资产依赖、支持字段补丁，只在 BSN 生成场景时生效，适合带子树结构和外部资源的复合对象。

### 什么时候用 BSN，什么时候直接用 `Commands.spawn`

两者最终做的事情是一样的——都是往 `World` 里写入实体和组件（`scene.spawn()` 底层也只是包成一个操作 `World` 的系统）。真正拉开差距的，是**组件在哪构造、资产依赖怎么传、以及怎么复用变体**：

| 对比维度 | `Commands.spawn`（命令式写法） | BSN 宏（声明式写法） |
|---|---|---|
| 构造组件值 | 要写全字段或补上 `..Default::default()` | 补丁语义，只写需要改的字段 |
| 资产引用 | 必须把 `Res<AssetServer>` 或 `ResMut<Assets<T>>` 逐层传进每个构造辅助函数 | 句柄字段直接写 `"player.png"` 或 `asset_value(...)`，**资产依赖不外泄到函数签名** |
| 父子嵌套 | 可用 `children![]` 内联，但子节点的资产依赖依然要层层透传 | `Children [...]` 内联，每层子节点各自解析依赖 |
| 实体互引 | 手动调用 `.id()` 记下来再赋值，先后顺序敏感 | 用 `#Name` 在同一作用域直接互引 |
| 绑定观察者 | 在实体命令上链式调用 `.observe(...)` | 直接在场景声明里写 `on(...)` |
| 组合与变体 | 写函数返回组件包，把参数手动透传下去 | 场景函数组合 + 叠加字段补丁就是新变体 |
| 失败处理 | 编译通过后运行期基本不会半途失败 | 立即生成遇到未加载依赖会报错（改用排队等待）；生成中途出错自动回滚半成品 |
| 缓存复用 | 每次全量重新构造 | 资产场景支持写时复制缓存，重复实例化时只重新合并顶层补丁 |

Bevy 官方发布说明里点出了老写法最大的痛点——**依赖外泄**：只要某个深层子节点需要贴图或字体，外层所有拼装函数的参数列表都得被迫背上 `&AssetServer`。而 BSN 靠 `Template` 在生成时统一向 `World` 要资源，场景函数签名非常干净。

选型建议很简单：

- 临时生成几个简单实体、逻辑几行就能写完：直接用 `Commands.spawn`，少一层概念弯绕。
- 有大量资产引用、深层嵌套层级、或者需要做出很多复用变体（尤其是复杂 UI 和场景配置）：优先用 BSN。

## 功能现状盘点：现在够不够用

| 能力 | 0.19 支持状态 | 说明 |
|---|---|---|
| 父子层级 / 任意关系 | 已支持 | `Children [...]` 以及任意 `RelationshipTarget` |
| 组合复用 | 已支持 | 场景函数互相包含 + 补丁；元组形式的场景同样实现 `Scene` |
| 字段级覆盖 | 已支持 | 多个补丁按顺序归并，未提到的字段保持原样 |
| 资产引用 | 已支持 | 支持路径字符串与 `asset_value` 内联资产 |
| 观察者逻辑 | 已支持 | `on()` 挂实体观察者，闭包可直接捕获环境变量 |
| 参数化与动态值 | 已支持 | 场景函数就是普通 Rust 函数，支持传参、`{expr}` 和 `props` |
| 循环批量生成 | 已支持 | 用 `Vec` / `impl SceneList` 配合 `{items}` 注入 |
| 条件分支 | 需变通 | 宏里没有内建 `if` / `match`，官方示范用 `Box<dyn Scene>` 变通 |
| `.bsn` 外部磁盘文件 | 尚未发布 | 底层已经就绪：`ScenePatch` 本身是资产，`:"a.bsn"` 语法已通，测试里有模拟加载器示范；正式格式发布前外部模型用 glTF |
| 场景缓存 | 部分支持 | 仅资产场景（`:` 前缀）实现了写时复制缓存，函数场景缓存尚未实现 |
| 场景热重载 | 尚未支持 | 要等 `.bsn` 磁盘格式发布后才能随资产监听一起生效 |
| 可视化编辑器 | 尚未支持 | 目前依靠代码和 `rust-analyzer` 的宏内补全/跳转 |
| 多场景叠加 | 已支持 | 多次调用 `spawn_scene_list` 或 `apply_scene` 即可，没有额外概念 |

总体来看，**“写场景”这一侧已经闭环够用，“管场景”（磁盘文件、可视化编辑、场景热重载）还在后续版本路上**。官方的务实建议也是：美术导出的外部内容继续用 glTF，代码侧的场景编排用 `bsn!` 宏。

## 和 Unity 场景 YAML 的全面对比

Unity 的 `.unity` 文件（文本序列化模式下）是一个多文档 YAML 流，每个序列化对象占一段（如 `!u!1 &100000 GameObject`、`!u!4 Transform`、`!u!114 MonoBehaviour`），场景内部对象靠 `fileID` 互引，外部资源靠 `.meta` 文件里的 `GUID` 加 `fileID` 定位。它本来就是为编辑器往返读写设计的机器存档，几乎没人手写。

### 本质定位差异

| 维度 | Unity 场景 YAML | Bevy BSN（0.19） |
|---|---|---|
| 本质 | 编辑器生成的运行时序列化存档（可读写往返） | 编译期展开为 Rust 代码的场景书写语法 |
| 主要作者 | 编辑器自动生成（人通过 Inspector 间接改） | 程序员直接手写（IDE 辅助补全） |
| 字段完整性 | 全量字段写死，打开文件所见即所得 | 补丁式书写，只写和默认值的差异 |
| 写错字段的后果 | 静默忽略或报警告，拖到运行时才暴露 | 直接编译报错，组件名、字段名、类型全检查 |
| 逻辑挂载方式 | `MonoBehaviour` 把数据和行为绑在同一个文件里 | 数据（`Component`）与逻辑（`System` / `Observer`）分离，`on()` 只挂事件回调 |

### 关键机制逐项对比

| 维度 | Unity | Bevy BSN | 取舍分析 |
|---|---|---|---|
| **组合复用** | Prefab 是独立资产文件，支持嵌套和多层 override（覆盖）链，改基础 Prefab 会向下传播 | 场景函数包含 + 字段补丁就地归并；`SceneComponent` 类似带参数的组件级预制体 | Unity 嵌套覆盖链太深时很难排查最终值从哪来；BSN 解析时把补丁全归并成一份，简单直接，但目前缺少独立 Prefab 文件（要等 `.bsn` + 缓存补齐） |
| **实体引用** | `fileID`，由编辑器和序列化器持久维护 | `#Name` 在宏作用域内解析成 `Entity` 编号 | `fileID` 跨会话持久稳定；`#Name` 只在生成期有效，组件里必须存解析后的 `Entity`，不能把 `EntityTemplate` 留进组件 |
| **资产引用** | `GUID + fileID`（配套 `.meta` 文件，移动文件不丢引用） | 资产路径字符串（经 `AssetServer` 去重）或 `asset_value` 内联 | Unity 改文件名更稳，但要背整套 `.meta` 生态；BSN 路径即约定，轻量无额外元数据文件 |
| **字段默认值** | 序列化文件里没有默认值概念，字段全部写死 | 类型 `Default` + 补丁覆盖，一行就能只改一个字段 | BSN 非常省字、Git diff 干净；代价是默认值藏在 Rust 源码里，单看场景代码看不出完整数值 |
| **类型安全** | 文本弱约束，改字段名或类型容易静默失效 | 展开后是标准 Rust 代码，编译期做完整类型检查，隐式 `Into` 转换也受类型约束 | 这是 BSN 相比所有纯文本场景格式最大的优势 |
| **版本控制** | 文本 YAML 本来就是为了支持版本 diff | 住在 `.rs` 源码里，极简语法同样对 diff 和合并友好 | 两者都方便做版本管理，BSN 多了一层编译期兜底 |
| **运行时修改** | 实例化后走脚本 API，回写 Prefab 靠编辑器 | 生成后就是普通实体和组件，直接用标准 ECS 读写，也可用 `PatchTemplate` 程序化打补丁 | Bevy 里改场景和改实体用同一套 API |
| **多根与子场景** | 一个 `.unity` 对应一个场景，多场景靠 Additive 叠加加载 | `bsn_list!` 原生支持多根，`{expr}` 随时把子列表塞进 `Children` | BSN 的复用粒度细到函数级，Unity 粒度在文件级 |
| **可视化编辑** | 完整场景视图、Inspector 和 Prefab 变体编辑 | 暂无，等 `.bsn` 文件格式与官方编辑器生态落地 | 现阶段 Bevy 偏重代码驱动的工作流 |
| **手写体验** | 几乎不可手写（手敲 `fileID` 和 `GUID` 极易出错） | 专为手写打磨，简洁顺手 | 两者最初的设计目标完全不同 |

用一句话收束这种差异：**Unity YAML 是编辑器的存档格式，BSN 是程序员的场景语言**。你在 Unity 里建立的“Prefab + 覆盖链”直觉，可以直接平移到 BSN 的“场景包含 + 补丁叠加”上，只是 BSN 解析时会把覆盖链直接归并展开，层级更浅、编译检查更严。

## 对自研渲染器项目的意义

1. **对渲染数据采集零侵入**：BSN 只是往 `World` 里放实体和组件的一种入口。生成完成后，它们和 `Commands.spawn` 或 glTF 加载出来的实体没有任何区别，自研渲染器照常通过 `Query<(&Mesh3d, &GlobalTransform)>` 读取即可。
2. **关于 `StandardMaterial` 的说明**：如果启用官方 `PbrPlugin`，`asset_value(Color::WHITE)` 会把 `StandardMaterial` 放进主世界的 `Assets<StandardMaterial>`。但在我们的自研渲染器宿主壳里，禁掉 `RenderPlugin` 后 `PbrPlugin` 也会一并禁用（详见 [DefaultPlugins 分类清单](DefaultPlugins分类.md)），因此自研渲染链路不会依赖 `PbrPlugin`，而是直接读取网格和 `GltfMaterial` 等数据组件。
3. **现成的 bindless 绑定参考**：读 `StandardMaterial` 源码时顺带可以看到它带了 `#[bindless(index_table(range(0..31)))]` 属性，用索引表加绑定数组来组织材质数据，对我们设计自研渲染器的 bindless（无绑定描述符）材质池很有参考价值。
4. **现成的原生对照示例**：`examples/3d/3d_scene.rs` 不改代码就能跑起来，非常适合当作验证官方渲染效果和帧率的对照组。

## 相关阅读

- [glTF 加载链路：从磁盘到 Mesh3d](glTF加载链路：从磁盘到Mesh3d.md)
- [DefaultPlugins 分类清单](DefaultPlugins分类.md)
- [实体写路径：Bundle、Commands 与 Query 改值](实体写路径：Bundle、Commands与Query改值.md)
- [Bevy 编辑器路线与代码热重载](Bevy编辑器路线与代码热重载.md)
- [Bevy 结构笔记](../Bevy结构笔记.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
