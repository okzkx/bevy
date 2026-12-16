# 错误处理语法糖：frenderer 借鉴与 ash_renderer 现行工具

这篇讲清楚 `ash_renderer` 里那些一行搞定错误处理的“语法糖”是从哪来的、早期参考 `frenderer` 搬过哪些东西，以及统一错误通道上线后**现在真正留下来在用的有哪些**。

错误处理的总原则和优雅退出机制见 [错误处理体系：两 Tier 思想与优雅退出](错误处理体系：两Tier思想与优雅退出.md)，统一通道原理见 [代码结构优化：统一错误通道定案](代码结构优化：统一错误通道定案.md)。

**先看现状结论：早期从 `frenderer` 整套移植过来的 8 个控制流宏和旧扩展 trait 大多已经退役；现在 `ash_renderer/src/common/error_syntax.rs` 里只留着真正顺手的一小套——两个分级扩展 trait（`ResultTierExt`、`OptionTierExt`）、两个构造函数（`fatal`、`warning`）、一个防刷屏日志器（`OnceLog`），以及 1 个判空早退宏（`unwrap_or_return!`）。**

## 1. 现在写代码实际用哪几件工具

现行 `ash_renderer/src/common/error_syntax.rs` 的全部成员都服务于“提前结束就冒泡、不提前结束就就地处理”的规则：

| 工具 | 作用 | 什么时候用 |
|---|---|---|
| `ResultTierExt::or_warn(msg)` / `or_fatal(msg)` | 给 `Result` 挂上一句中文说明并标上严重级别（警告或致命），方便直接 `?` 冒泡 | 签名是 `Result<(), BevyError>` 的系统里 |
| `OptionTierExt::ok_or_warn(msg)` / `ok_or_fatal(msg)` | `Option` 为 `None` 时直接变成带说明和级别的 `BevyError`，一行 `?` 结束 | 判空后需要立刻结束系统，不想写一长串 `let Some(...) else` |
| `fatal(msg, err)` / `warning(msg)` | 直接构造一个致命或警告级别的 `BevyError` | 在 `match` 分支里已经拿到错误对象、准备手动返回 `Err(...)` 时 |
| `OnceLog` | 让同一类警告只打印一次，防止每帧刷屏 | 缺相机、缺可选设置这类只需要提醒一次的状态 |
| `unwrap_or_return!` | `Option` 为 `None` 时直接 `return`（不传返回值时默认返回 `Default::default()`） | 没有返回值（`()`）的普通系统或辅助函数里做判空早退 |

## 2. 早期参考来源：`frenderer` 的“就地消化”宏家族（历史背景）

项目刚搭完宿主壳时，曾经完整总结并试着移植过参照工程 `frenderer`（`F:\okzkx\rust-frenderer\modules\common\syntax`）的错误处理语法糖。了解它有助于看懂为什么我们的宏长这样、以及为什么后来裁掉了大部分。

`frenderer` 的思路非常彻底：**全库基本不用自定义错误枚举，靠 `anyhow::Result` 一种错误走天下，并且主打“错误就地消化”**——出错后不往上层抛、不 `panic!`，而是原地打条警告日志、跳过当前元素或用默认值兜底继续跑。

它当时有两套配套工具：

### ① 扩展方法（区分“旁路”和“出口”）

- **旁路方法**（记录完日志，错误继续往下传）：`Result::warn()` 打完警告原样透传错误，方便继续 `?`；`Result::info()` 只打一行调试信息。
- **出口方法**（错误到此结束，转成安全值）：`Result::warn_ok()` 警告后变成 `Option`；`Result::warn_unwrap_or_default()` 警告后返回默认值；`Option::some()` 则把 `None` 升格成 `Err`，方便接进 `?` 链。

### ② 8 个控制流宏（把 `let ... else` 写成一行）

命名规律很整齐：**前缀决定输入类型，后缀决定失败后怎么跳出**（带 `_return` 直接返回，不带后缀则执行 `continue` 之类的跳转语句）：

| 宏家族 | 吃什么输入 | 在 `frenderer` 里的典型用途 |
|---|---|---|
| `unwrap_or!` / `unwrap_or_return!` | `Option` | 找不到元素就 `continue` 或 `return`（当时用量最高，合计近 500 处） |
| `warn_unwrap_or!` / `warn_unwrap_or_return!` | `Result`（先打警告） | 单个对象取数或构建失败时记一笔并跳过，别拖垮整帧 |
| `or!` / `or_return!` | `bool` | 前置条件不满足时一行早退 |
| `matches_or!` / `matches_or_return!` | 任意模式匹配 | 按模式解包失败时早退 |
| `lock_mutex!` | `Mutex`（未搬进本项目） | 处理锁中毒 |

比如在逐个收集渲染物体时，一行就能写成：

```rust
// 示意：frenderer 历史写法，缺数据时记日志并跳过当前元素
let pack = warn_unwrap_or!(render_tool_pack_index_sp_map().get_mut(idx), continue);
```

## 3. 当年移植进 `ash_renderer` 做了哪些取舍，后来又为什么精简了

最初搬进来时，代码放在旧路径 `common/syntax.rs`（后来在步骤 11.6 改名为 `common/error_syntax.rs`），当时做了几项针对 Bevy 的改造：

- 把日志底库换成了 `bevy::log`，宏内部走全限定路径调用，不需要调用方额外导入一堆 trait；
- 没搬 `singleton`（Bevy 里用 `Resource` 更合适）、没搬 `lock_mutex!`（Bevy 调度器管数据并发，业务系统不手动持锁），也没搬 `Option::some()`；
- 当时还顺手加过一个 `unwrap_or_panic!` 给极端断言占位，但一直没真正用过。

到了 2026-10-10 上线**统一错误通道**之后，情况变了：

- Bevy 系统可以直接返回 `Result<(), BevyError>`，用 `?` 把错误交上去由 `tier_handler` 统一打日志、按 `Warning` / `Error` 分流；
- 以前靠一堆 `warn_unwrap_or_return!` 宏硬撑的早退逻辑，现在用 `.or_warn(...)`、`.or_fatal(...)`、`ok_or_fatal(...)` 更直白，类型检查也更严，而且不需要到处靠宏藏控制流；
- 因此 8 个旧宏、旧的 `LogDebug` / `WarnOrDefault` / `UnwrapPanic` trait 以及从未用过的 `unwrap_or_panic!` 全部退役，只留下最干净的 `unwrap_or_return!` 给不返回 `Result` 的普通函数做判空早退。

## 4. 三层工具现在的清晰分工

经过这一轮精简，整个项目的错误处理分工很干净，互不打架：

1. **需要按错误种类走不同分支时**：用 `thiserror` 定义的 `VulkanError`（比如显式区分 `SwapchainOutOfDate` 和真正的驱动失败）。
2. **返回 `Result<(), BevyError>` 的系统需要提前结束时**：用 `or_warn` / `or_fatal` / `ok_or_warn` / `ok_or_fatal` 挂上中文说明直接 `?` 冒泡，交由 `tier_handler` 统一收口。
3. **不返回 `Result` 的普通函数或循环内逐项降级**：就地打日志（防刷屏用 `OnceLog`）后继续，或用 `unwrap_or_return!` 判空早退。

## 涉及源码

- `ash_renderer/src/common/error_syntax.rs`（现行语法糖实现）
- `ash_renderer/src/common/error.rs`（`VulkanError` 与统一错误处理器）
- `ash_renderer/src/common/once_log.rs`（`OnceLog` 一次性日志工具）
