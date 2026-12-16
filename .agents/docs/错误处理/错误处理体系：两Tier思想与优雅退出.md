# 错误处理体系：两 Tier 思想与优雅退出

写 Vulkan 渲染器最怕两件事：一是小毛病直接把整个程序崩掉，二是大毛病硬用 `panic!` 炸开，结果显卡资源乱序销毁、触发驱动崩溃甚至连退出原因都看不清。

这篇讲清 `ash_renderer` 处理错误的总思路，以及这套机制是怎么和 Bevy 接起来的。

**全项目只守一条总原则：非必要绝不 `panic!`，所有失败只分成两层——不影响继续跑的打条警告跳过（Tier 1），影响继续跑的把错往上报、让程序干净退出（Tier 2）。**

## 1. 为什么非要分两层，而且尽量不用 `panic!`

在普通 Rust 工具里，遇到异常直接 `panic!` 看起来省事；但在 Vulkan 渲染器里，这样做会直接带来正确性问题：

- **资源销毁顺序会乱掉**：`panic!` 展开栈清理 Bevy 的 `World` 时，所有全局资源的 `Drop` 顺序是不保证的。万一底层的 `Device` 比 `Swapchain` 或显存缓冲先销毁，后面还在调 `destroy_*` 就会直接踩到 Vulkan 未定义行为。
- **窗口可能比显卡资源先死**：正常退出流程会在关闭操作系统窗口之前，先让显卡排空所有在飞工作，再严格按“功能模块 → 帧资源和交换链 → 常驻池 → 设备”的反序拆掉资源。
- **退出码和报错人话都能留住**：通过 Bevy 的 `AppExit` 正常退出时，`main` 会把非零退出码稳稳交回给命令行或测试脚本，日志里也能带上清清楚楚的中文上下文，而不是一团冷冰冰的栈崩溃信息。

所以项目把所有运行期失败一刀切成两类：

1. **Tier 1（不影响继续运行）**：比如某张贴图还没加载完、某个网格格式不支持、这一帧刚好缺相机。做法是打一条警告日志（必要时去重，避免刷屏），跳过当前项或这一帧，下一帧照常跑。
2. **Tier 2（影响继续运行）**：比如 Vulkan 设备初始化失败、显存池容量保证失败、提交到显卡失败导致同步状态不可信。做法是把错误连同中文说明用 `?` 往上报，交由统一处理器记录错误日志并触发优雅退出。

至于 `panic!`，理论上只留给“内部不变量彻底坏掉、必须靠崩溃调用栈取证”的极端场景，本项目目前的生产代码里已经把这类逃生口全部清零。

## 2. 项目里的错误类型怎么分

`ash_renderer/src/common/error.rs` 用 `thiserror` 定义了核心枚举 `VulkanError`，把不同性质的问题区分开，方便在需要分支处理的地方精确匹配：

| 变体 | 代表什么意思 | 通常怎么处理 |
|---|---|---|
| `SwapchainOutOfDate` | 交换链和窗口尺寸对不上了（比如缩放或最小化窗口） | **这是正常控制流，不算真出错**：重建交换链后下一帧重试就行 |
| `Vk(vk::Result)` | 底层 Vulkan 接口返回了真正的失败码 | 按场景决定重来还是致命退出（提交阶段失败一律致命退出） |
| `Contract(String)` | 运行期约定被打破（比如刚保证完容量，缓冲却还是空的） | 内部状态已经不可信，按 Tier 2 优雅退出 |
| `Capacity(String)` | 固定容量用满或范围越界 | 明确拒绝，绝不悄悄截断或越界读写 |
| `Init(String)` | 启动初始化阶段的链路错误（带清晰上下文） | 按 Tier 2 优雅退出，一个渲染资源都不往 World 里塞 |

## 3. Tier 1 和 Tier 2 在代码里具体怎么落

### Tier 1：就地处理，绝不打断全局

不是所有出错都该用 `?` 往外抛。下面这几类情况都在原地消化掉：

- **循环里单个物体或资产出问题**：比如上传链扫到某个网格格式不支持、或者材质还没加载好，就地记一条去重警告然后 `continue`，让剩下的正常物体继续上传，这个坏项留待下帧重试。
- **把错误当成正常分支**：典型例子是获取交换链图像或提交呈现时收到 `SwapchainOutOfDate`，代码里用 `match` 显式接住，重建交换链再继续。
- **不影响画面的缺省兜底**：比如场景里还没放相机时先用单位矩阵顶着，同时只打一次警告提醒，不刷屏。

### Tier 2：统一错误通道一条龙干净收尾

只要一次失败要求当前系统**立刻提前结束返回**，就统一交给 Bevy 的错误通道处理。整条链路从出错到退出长这样：

```text
1. 启动或运行期系统返回 Result<(), BevyError>
   例如 init_vulkan 调 try_init_vulkan(...)
     ├─ 取窗口句柄、建 Context / Swapchain / FramePool / 各功能模块（内部一路裸 ?）
     └─ 最外层只写一次 .or_fatal("Vulkan 初始化失败……")? 把错抛出去

2. Bevy 执行器接住 Err，交给统一处理器 tier_handler（common/error.rs）
   ├─ Severity::Warning        → 打 warn 日志后丢弃，下一帧照常跑（Tier 1）
   ├─ Ignore/Trace/Debug/Info  → 打 info 日志，不退出
   └─ Error（或无负载的 Panic） → 打 error 日志（自带出错系统名和中文说明），把全局标志 FATAL 置为 true

3. 停手与退出
   ├─ 上传和绘制入口先查 fatal_pending()：发现 FATAL 已置位就立刻跳过，绝不再往同步状态已坏的显卡提交命令
   ├─ 下一帧最开头的看门系统 fatal_gate（挂在 First 阶段）看到 FATAL，写入 AppExit::error()（靠 EXIT_WRITTEN 去重只写一次）
   ├─ teardown_vulkan（挂在 OnAppExitSystems）先等显卡排空，再严格反序销毁所有 Vulkan 资源
   └─ 窗口最后关闭，main() 把 AppExit 的错误码 1 交给操作系统
```

为了让这条退出链绝对不会半路翻车，代码里配了三道硬保障：

1. **资源全有或全无**：`try_init_vulkan` 在内部把所有资源都建好才打包返回，外层确认全部成功后再一次性插进 `World`。如果中途失败，局部变量自动逆序释放，不会在 `World` 里留下半套残缺资源。
2. **渲染系统带存在守卫**：主帧循环 `draw_frame` 挂着 `.run_if(resource_exists::<Context>)`，一旦初始化失败，渲染系统根本不会运行，不会因为缺少 `Res<Context>` 而触发 Bevy 报错。
3. **入口检查 `fatal_pending()`**：如果某帧提交中途失败、同步状态已经不可靠，后续系统立刻停手，避免下一帧去死等一个永远不会到来的完成通知（fence）。

另外，真正由 Rust 底层触发的真 `panic!`（带 panic 负载）会被 `tier_handler` 原样 `resume_unwind` 放行，确保极端情况下不会吞掉崩溃调用栈。

## 4. 历史上怎么验证过这套机制

这套机制在早期“外层壳函数”版本（2026-09-21）和后来改造成“统一错误通道”版本（2026-10-10）时都做过破坏性实测：

- **人为制造初始化失败**：往实例扩展列表里塞一个不存在的假扩展名 `VK_KHR_bogus_exit_test`，`vkCreateInstance` 返回 `ExtensionNotPresent`。结果程序完整打印出出错系统名和中文原因，触发优雅退出，返回退出码 `1`，全程零 `panic!`。
- **正常关闭窗口（`WM_CLOSE`）**：`teardown_vulkan` 按严格反序拆除所有资源，退出码为 `0`，Vulkan 验证层零报错。
- **日常运行与逐项降级**：缺材质、资产未到货时只在日志里去重提醒一次，渲染循环丝毫不受影响。

## 5. 日常写代码的四条红线

1. **生产代码禁用 `panic!` / `unwrap()` / `expect()`**：能跳过的就地记日志继续（Tier 1），不能继续的挂说明文字用 `?` 走统一通道（Tier 2）；不变量检查也改返回错误，不直接崩进程。
2. **新增会失败的系统时先查两件事**：签名是不是 `Result<(), BevyError>`？如果依赖初始化资源，有没有加 `run_if(resource_exists::<...>)` 守卫？
3. **正常控制流老老实实用 `match`**：像 `SwapchainOutOfDate` 这种需要重建重试的分支，显式匹配处理，别一股脑吞掉或当致命错误抛出去。
4. **详细写法与宏工具对照**：具体什么时候冒泡、怎么挑 `or_warn` / `or_fatal` / `ok_or_fatal`，以 [统一错误通道定案](代码结构优化：统一错误通道定案.md) 和 [System 错误处理规范](../../rules/System错误处理规范.md) 为准。

## 涉及源码

- `ash_renderer/src/common/error.rs`：`VulkanError`、`FATAL`、`EXIT_WRITTEN`、`fatal_pending`、`tier_handler`、`fatal_gate`
- `ash_renderer/src/common/error_syntax.rs`：`ResultTierExt`、`OptionTierExt`、`fatal`、`warning`、`OnceLog`、`unwrap_or_return!`
- `ash_renderer/src/main.rs`：注册 `set_error_handler(tier_handler)` 与 `First` 阶段的 `fatal_gate`
- `ash_renderer/src/driver/vulkan_lifecycle.rs`：`init_vulkan` / `try_init_vulkan` 与 `teardown_vulkan`
