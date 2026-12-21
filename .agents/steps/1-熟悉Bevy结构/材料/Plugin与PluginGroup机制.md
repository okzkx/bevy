# Plugin 与 PluginGroup 机制

写 Bevy 程序时，几乎每个项目的 `main` 函数里都会出现类似 `app.add_plugins(DefaultPlugins.build().disable::<RenderPlugin>())` 的链式调用。这条调用背后到底发生了什么？`Plugin`（插件）的生命周期分哪几步？为什么 `DefaultPlugins` 源码里会出现三个冒号 `bevy_app:::PanicHandlerPlugin` 和 `#[custom(...)]` 这种看起来不合法的 Rust 语法？这篇文章把这套插件机制从源码到宏展开一次讲透。

**核心判断：往 `App` 里加插件本质上就是同步调用它的 `build(app)` 方法；而 `DefaultPlugins` 是一个先按编译特性收集插件清单、再允许按类型开关、最后逐个执行 `build` 的插件组（`PluginGroup`），被 `.disable::<T>()` 关掉的插件根本不会执行 `build`。**

## `Plugin`：添加插件，本质就是立刻执行 `build`

调用 `app.add_plugins(T)` 时，底层最核心的一行代码就是同步调用 `plugin.build(self)`（位于 `crates/bevy_app/src/app.rs`，外层套了 `AssertUnwindSafe` 异常捕获和 `plugin_build_depth` 计数器来防止重入）。

看它的 trait 方法签名：`fn build(&self, app: &mut App)`（位于 `crates/bevy_app/src/plugin.rs`）。注意接收者是不可变引用 `&self`——这意味着**插件自己不应该保存运行期状态**，它要做的只是把资源、系统和子应用全部装进 `app` 里；`build` 跑完后，插件本体基本只剩一个名字用来防重复注册。

一个插件完整的生命周期分为四个阶段：

| 阶段 | 执行时机 | 典型用途 |
|---|---|---|
| `build` | 调用 `add_plugins` 时**立刻**同步执行 | 插入资源、注册系统、创建子应用（`SubApp`） |
| `ready` | 全部插件 `build` 完后、首帧开始前循环轮询 | 返回 `false` 可推迟启动，常用于等待异步资源或渲染管线编译就绪 |
| `finish` | 所有插件都 `ready` 后、第一帧之前执行一次 | 做需要跨插件依赖的收尾初始化 |
| `cleanup` | `finish` 之后紧接着执行一次 | 清理启动阶段用的临时资源 |

注意后两个阶段 `finish` 和 `cleanup` 是由主循环 `runner` 负责触发的——例如最简单的 `run_once` 里就是在跑第一帧前依次调 `app.finish()` 和 `app.cleanup()`。

## 插件套插件，以及插件组（`PluginGroup`）

当功能变大时，Bevy 提供两种打包插件的方式：

- **插件嵌套插件**：在一个 `Plugin::build` 内部直接继续调用 `app.add_plugins(OtherPlugin)`。
- **插件组（`PluginGroup`）**：`DefaultPlugins` 本身并不是 `Plugin`，而是 `PluginGroup`。调用 `group.build()` 会返回一个装满待建插件清单的 `PluginGroupBuilder`。巧妙之处在于 **`PluginGroupBuilder` 自己也实现了 `PluginGroup`**（它的 `build(self)` 直接返回自身），所以不管是原始插件组，还是调完 `.set()` / `.disable()` 后的 builder，都能直接喂给 `app.add_plugins(...)`。

整条执行链条非常清晰：

```text
App::add_plugins(DefaultPlugins)
└─ DefaultPlugins::build()         ← 宏生成的函数：按 feature 条件把清单装进 builder（此时尚未执行任何插件）
   └─ App 拿到 PluginGroupBuilder（它自己也是 PluginGroup）
      └─ 遍历清单，逐条执行 plugin.build(app)   ← 真正把资源和系统装进 App
```

## 拆解 `DefaultPlugins`：`plugin_group!` 宏是怎么展开的

打开 `crates/bevy_internal/src/default_plugins.rs`，整个文件几乎就是一次 `plugin_group!` 宏调用。里面最让人困惑的有两个写法：三个冒号 `:::` 和 `#[custom(...)]`。

### 为什么源码里会出现三个冒号 `:::`

清单里的条目写成 `bevy_app:::PanicHandlerPlugin`。在普通 Rust 语法里 `a:::b` 肯定过不了编译，但它是专门写给 `plugin_group!` 宏（定义在 `crates/bevy_app/src/plugin_group.rs`）匹配用的自定义模式：

```rust
$($plugin_path:ident::)* : $plugin_name:ident
// 含义：零个或多个“模块名::”，紧跟一个单独的冒号“:”，再跟插件类型名
```

Rust 词法分析器会把三个冒号 `:::` 拆成两个记号：`::` 和 `:`。因为不同插件的模块路径层数不固定（可能是 0 段、1 段或 2 段），如果全用 `::`，声明宏就没法分清哪一段是路径的结尾、哪一段是插件名；中间多出来的那个单独 `:` 就是显式分隔符。

| 源码写法 | 宏拆出来的结构 |
|---|---|
| `:IgnoreAmbiguitiesPlugin` | 路径 0 段 + 分隔符 `:` + 类型名 `IgnoreAmbiguitiesPlugin` |
| `bevy_app:::PanicHandlerPlugin` | 路径 1 段（`bevy_app::`）+ 分隔符 `:` + 类型名 `PanicHandlerPlugin` |
| `bevy_render::pipelined_rendering:::PipelinedRenderingPlugin` | 路径 2 段（`bevy_render::pipelined_rendering::`）+ 分隔符 `:` + 类型名 `PipelinedRenderingPlugin` |

### 宏展开后的真实 Rust 代码

把 `plugin_group!` 宏手工还原后，`DefaultPlugins` 实际上就长下面这样：

```rust
/// This plugin group will add all the default plugins for a *Bevy* application:
///
/// - PanicHandlerPlugin（自动生成指向 bevy_app::PanicHandlerPlugin 的 rustdoc 链接）
/// - LogPlugin（启用 bevy_log feature 时加入，指向 bevy_log::LogPlugin）
/// - ...（每条列表项由宏用 stringify! 拼接生成）
pub struct DefaultPlugins; // 空结构体，不含任何字段，清单全在 build() 返回的 builder 里

impl PluginGroup for DefaultPlugins {
    fn build(self) -> PluginGroupBuilder {
        let mut group = PluginGroupBuilder::start::<Self>();

        // 对应条目：bevy_app:::PanicHandlerPlugin（无条件加入）
        {
            const _: () = {
                const fn check_default<T: Default>() {}
                check_default::<bevy_app::PanicHandlerPlugin>();
            };
            group = group.add(<bevy_app::PanicHandlerPlugin>::default());
        }

        // 对应条目：#[cfg(feature = "bevy_log")] bevy_log:::LogPlugin
        #[cfg(feature = "bevy_log")]
        {
            const _: () = {
                const fn check_default<T: Default>() {}
                check_default::<bevy_log::LogPlugin>();
            };
            group = group.add(<bevy_log::LogPlugin>::default());
        }

        // 对应条目：bevy_render::pipelined_rendering:::PipelinedRenderingPlugin（两段路径 + 双重条件编译）
        #[cfg(feature = "bevy_render")]
        #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
        {
            const _: () = {
                const fn check_default<T: Default>() {}
                check_default::<bevy_render::pipelined_rendering::PipelinedRenderingPlugin>();
            };
            group = group.add(
                <bevy_render::pipelined_rendering::PipelinedRenderingPlugin>::default(),
            );
        }

        // 其余条目同理，最后返回组装好的 builder
        group
    }
}
```

宏之所以费劲把模块路径和插件名拆开捕获，是为了同时干四件事：

1. **拼回合法 Rust 路径**：三冒号只活在宏匹配阶段，展开后拼成正常的 `bevy_app::PanicHandlerPlugin` 来调用 `::default()`。
2. **自动生成 API 文档列表**：用 `stringify!` 把插件名和完整路径拼成 rustdoc 跳转链接，放进 `DefaultPlugins` 的文档注释里。
3. **自动生成特性开关**：在常见条目里，第一段 crate 名正好就是 Cargo feature 名，用来生成 `#[cfg(feature = "...")]`。
4. **编译期校验 `Default`**：为每个条目塞进一段 `check_default::<插件类型>()` 常量检查，确保所有进组的插件都实现了 `Default`。

### `#[custom(...)]` 是干什么用的

源码里偶尔能看到类似 `#[custom(cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded")))]` 的写法。Rust 语言本身没有 `#[custom]` 属性，它也是 `plugin_group!` 宏里的一个匹配标记。

因为宏只给最简单的 `#[cfg(feature = "字面量")]` 写了专门匹配分支，遇到 `cfg(all(...))` 或 `cfg(not(...))` 这类复合条件就匹配不上。于是作者加了 `#[custom($plugin_meta:meta)]` 这个万能壳：宏匹配到它之后，**把外面的 `custom(...)` 壳剥掉，把里面的属性原样贴回展开代码里**，最终变成真正生效的 `#[cfg(all(...))]`。

### 链式调用 `set`、`disable` 和 `build` 是怎么串起来的

这套流畅的链式写法并不在宏里，而是 `PluginGroup` trait 和 `PluginGroupBuilder` 的配合结果：

- 写 `DefaultPlugins.set(WindowPlugin { ... })` 时，实际调用的是 `PluginGroup::set` 的默认方法，它内部先调 `self.build()` 把组展开成 `PluginGroupBuilder`，再调用 builder 的 `.set(plugin)` 替换掉默认配置。
- 因为 builder 自己实现了 `PluginGroup`，返回 builder 后你可以继续在后面无限串 `.set(...)` 或 `.disable::<RenderPlugin>()`，最后直接传给 `app.add_plugins(...)`。

## 对本项目的实用结论

回头看我们搭建自研渲染器宿主壳时最核心的一句代码：

```rust
app.add_plugins(DefaultPlugins.build().disable::<RenderPlugin>());
```

它背后的三步动作现在清清楚楚：

1. **`build()`**：按当前 Cargo 特性把全部默认插件按声明顺序装进 `PluginGroupBuilder`（底层是一张 `TypeId → PluginEntry { plugin, enabled }` 的映射表）。
2. **`disable::<RenderPlugin>()`**：按插件的 `TypeId`（类型唯一标识）找到对应条目，把 `enabled` 设为 `false`，完全不依赖你调用 `disable` 的先后顺序。
3. **`add_plugins(...)`**：遍历这张表，跳过所有 `enabled == false` 的条目——**被禁用的插件压根不会执行 `build()`**，所以 `RenderApp` 不会被创建，wgpu 也不会初始化。

而我们自己写的 Vulkan 渲染器，同样只需实现一个普通的 `Plugin`：在 `build()` 里创建 Vulkan 上下文资源、注册采集和绘制系统，挂进 `App` 就能无缝融入 Bevy 生命周期。

## 相关阅读

- [Bevy 结构笔记](../Bevy结构笔记.md)
- [DefaultPlugins 分类清单](DefaultPlugins分类.md)
- [开发工具与语法笔记](../../../docs/笔记/工程方法/开发工具与语法笔记.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
