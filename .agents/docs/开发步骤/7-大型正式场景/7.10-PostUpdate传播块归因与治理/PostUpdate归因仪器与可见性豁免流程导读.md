# PostUpdate 耗时拆解工具与可见性组件移除流程导读

这篇导读讲清楚 7.10 落地的两件事：怎么在**不改业务代码**的前提下，把 Bevy `PostUpdate` 阶段的耗时精确拆解到每一个系统（毫秒级）；以及查明真相后，为什么可以放心地把宿主世界里所有实体的 Bevy 可见性组件全部摘掉。完整实测数据与对比结果见[施工记录](7.10.1-7.10.3-PostUpdate传播块归因与治理施工记录：trace归因仪器、可见性集群豁免与候选计数治理.md)。

**因为 `ash_renderer` 用自研 Vulkan 管线接管了整个渲染流程，Bevy 内置的 `Visibility`、`InheritedVisibility`、`ViewVisibility` 三个可见性组件在全仓里已经没有任何地方读取，却仍在 `PostUpdate` 阶段白白遍历上万个实体、在 `zero_day` 上每帧吃掉约 5.8 ms；用 `trace_chrome` 定位出这笔白工后，直接移除这三个组件就能无损收回耗时。**

## 一、零代码侵入的系统级耗时拆解（`trace_chrome`）

只需要在编译时打开 Bevy 自带的追踪特性，就能把每个系统每一帧的运行时间录成 Chrome Trace JSON 文件，再用脚本聚合成排名表：

```text
1. 带追踪特性编译：
   cargo build -p ash_renderer --features bevy/trace_chrome,bevy/trace
2. 环境变量指定输出路径并运行：
   TRACE_CHROME=<json 路径> ./target/debug/ash_renderer.exe ...
3. 优雅关闭程序落盘：
   发送 WM_CLOSE 正常退出 → bevy_log 的 FlushGuard 析构把缓冲区刷成完整 JSON
4. 离线聚合统计：
   python .temp/7.10/aggregate.py <json 路径> <稳态起点秒>
```

底层工作原理很直接：`bevy_ecs/trace` 在每个系统初始化时，会自动给它包上一层 `info_span!(parent: None, "system", name = 系统类型名)`（位于 `bevy_ecs` 的 `function_system.rs:51`），运行期由 `tracing-chrome` 逐条写出成对的开始（`B`）与结束（`E`）事件，聚合脚本再按线程调用栈把它们配对，按系统短名汇总平均耗时。

使用这套工具时有三条必须注意的纪律：

1. **匹配调度区间要用精确前缀**：统计每个 `Schedule` 耗时时必须精确匹配 `"name":"schedule:`。第一版脚本只做了模糊匹配，结果把辅助区间 `check schedule ticks` 也混进来了，配对错位后甚至算出了负时长。
2. **系统追踪区间没有父子层级**：因为 Bevy 发出的系统 `span` 指定了 `parent: None`，从 JSON 里没法直接按树形结构看出某个系统属于哪个调度阶段，需要对照源码里的系统注册位置来归类（例如 `bevy_camera/visibility` 和 `bevy_animation` 注册在 `PostUpdate`，而 `draw_frame` 注册在 `Last`，后者归入 7.11 单独分析）。
3. **追踪本身开销不小**：开启全量追踪跑完 `zero_day` 会产生高达 **1.7 GB** 的 JSON 文件，写追踪日志本身就会拉高绝对毫秒数。看结果时务必注明“含追踪开销”，重点看系统之间的占比量级以及优化前后的相对变化。

## 二、可见性组件豁免机制（`visibility_exempt.rs`）

找到 `bevy_camera/visibility` 系列系统白吃 5.8 ms/帧之后，7.10 加了一个极其干脆的清理系统：

```text
每帧 PostUpdate 阶段：
  visibility_exempt 系统遍历 Query<Entity, With<Visibility>>
    → 对命中实体发出 commands.remove::<(Visibility, InheritedVisibility, ViewVisibility)>()
  （Commands 在本调度末尾统一生效：新冒出来的实体只会多跑一帧内置可见性系统，下一帧起彻底退出）
```

这套做法为什么完全安全、没有副作用？看四点就明白：

- **全仓零消费者**：检索整个项目没有任何代码读取这三个可见性组件。本渲染器的视锥剔除、LOD 选档和 Hi-Z 遮挡剔除全在 GPU 管线里自己完成（步骤 5 成果）；`ViewVisibility` 原本是给 Bevy 自带渲染器用的，禁用 Bevy 渲染器后整条可见性计算链完全成了无人消费的白工（在 `zero_day` 7160 个实体上每帧白花约 5.8 ms）。
- **移除后立刻降为零开销**：摘掉这三个组件后，Bevy 内置的可见性系统查询（大多带 `With<Visibility>` 过滤）再也匹配不到任何实体，在 `PostUpdate` 里退化成瞬间结束的空查询。连相机实体也不用留情——我们的 `frame.rs` 只读取相机的 `Projection` 和 `GlobalTransform`，摘掉相机的可见性组件后，连内置的相机视锥检查都会直接跳空。
- **不影响变换传播与编辑器功能**：`GlobalTransform` 坐标父子传播、实例记录表同步、BRP `set-transform` 读写、实体树调试面板以及 `Mesh3d` 查询都不依赖可见性组件，移除后功能零回退。
- **自动兜底后续新实体**：之后加载新 glTF 模型或通过 BRP 新建实体时，Bevy 的必填组件（required components）机制仍会自动给新实体重新挂上这三件套；下一帧 `visibility_exempt` 会再次自动捕获并摘掉，幂等且不会累积泄漏，累计移除次数记在 `VisibilityExemptStats` 里方便核查。

## 三、本段新增与改动文件分工

| 文件 | 负责什么 |
|---|---|
| `ash_renderer/src/scene/mechanism/host/visibility_exempt.rs`（新增） | 实现三件套移除系统、插件注册与 `VisibilityExemptStats` 统计 |
| `ash_renderer/src/scene/mechanism/assets/ledger.rs`（修改 `update_ledger`） | 把原本每帧 `O(N)` 扫描计数得到的 `scan_candidates`，改成直接读取实例表行数（两者恒等），省掉一次多余遍历 |
| `ash_renderer/src/scene/mod.rs`、`mechanism/mod.rs`、`main.rs` | 导出并装配可见性豁免插件 |
| `.temp/7.10/aggregate.py`（临时脚本，不提交进仓库） | 流式解析超大 Chrome Trace JSON 的聚合脚本，7.11 继续复用 |
