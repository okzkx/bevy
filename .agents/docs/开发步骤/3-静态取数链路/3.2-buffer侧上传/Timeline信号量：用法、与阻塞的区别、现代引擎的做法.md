# Timeline 信号量：用法、与阻塞的区别及现代引擎的做法

在把模型和贴图搬进显存的时候，最省事但最伤帧率的办法，是每上传一个资源就让 CPU 调用一次 `device_wait_idle` 干等 GPU 拷完。为了摆脱这种串行卡顿，步骤 3.2 引入了 timeline semaphore（时间线信号量）。这篇机制笔记重点讲清两件事：timeline 信号量具体怎么用、它和 CPU 原地阻塞到底差在哪，以及 D3D12、Unreal Engine、Unity 等现代引擎在同一个位置是怎么设计的。**核心原理一句话就能说透：timeline 信号量是一个单调递增的 64 位进度计数器，CPU 和 GPU 都能读取和等待——上传每完成一批就把数字往前推一格，渲染提交在 GPU 队列上“等到这个数字再开工”，从而把“等拷贝完成”从 CPU 干等搬进了 GPU 内部依赖链。**

> 说明：本文是步骤 3.2.4 `flush_uploads` 的设计依据，对应《[施工 3.2 README](README.md)》与《[3.2.1 施工记录](3.2.1-Context扩展：transfer队列族与timeline信号量开关.md)》。

## 一、Timeline 信号量怎么用

### 它和二值信号量（binary semaphore）有什么区别

在引入上传之前，我们的帧循环只用过 binary semaphore（二值信号量，只有“触发/未触发”两种状态，用来衔接交换链取图和画面呈交）。上传链路换成 timeline 信号量后，灵活性完全不同：

| 对比维度 | binary 信号量（现有帧循环在用） | timeline 信号量（3.2.4 上传引入） |
|---|---|---|
| 内部状态 | 只有“响/未响”两种状态 | 64 位无符号单调递增整数，创建一次可无限推进 |
| 提交写法 | `SubmitInfo` 里的 wait / signal（不带数值） | `SubmitInfo2` 搭配 `SemaphoreSubmitInfo::value` |
| CPU 能不能直接等 | 不能（CPU 等待只能另建 fence 栅栏） | 可以，调用 `vkWaitSemaphores` 带超时等到指定数值 |
| CPU 能不能查进度 | 查不到 | 可以，调用 `vkGetSemaphoreCounterValue` 随时查当前进度 |
| 复用规则 | 用完必须重置，signal 和 wait 必须严格一一配对 | 不用重置；即使第 N 批还没被等完，也可以继续推进到 N + 1 |
| 典型用途 | 交换链画面呈交握手（`image_available` / `render_finished`） | 上传批次完成票据 |

创建方法也很简单：在 `SemaphoreCreateInfo` 的 `pNext` 链上挂一个 `SemaphoreTypeCreateInfo`，把类型设为 `TIMELINE` 并指定初始值即可。

### 最容易踩的坑：支持、启用、使用是三件不同的事

在 Vulkan 里用任何进阶特性，都必须把下面三步严格分开，缺一步都算违规：

1. **硬件支持**：调用 `vkGetPhysicalDeviceFeatures2` 查到 `Vulkan12Features.timelineSemaphore = true`，只代表这张显卡**有能力**支持它。
2. **显式启用**：创建逻辑设备（`vkCreateDevice`）时，必须在 `pNext` 链里显式打开 `Vulkan12Features.timeline_semaphore(true)`（否则创建 TIMELINE 信号量会违反 `VUID-VkSemaphoreTypeCreateInfo-timelineSemaphore-03252`）；同理，调用 `vkQueueSubmit2` 也必须显式启用 `synchronization2`（否则违反 `VUID-vkQueueSubmit2-synchronization2-03866`）。
3. **合法使用**：前两步都齐备之后，再提交和等待才符合规范。

这里顺手纠正三个特别容易误解的说法：

- **`Vulkan12Features` 不是“用来兼容老版 1.2 设备的”**：它代表的是“在 Vulkan 1.2 纳入核心的那批细粒度特性”。即便程序用的是 Vulkan 1.3，照样要通过这个结构体开启 `timelineSemaphore`；`Vulkan13Features` 只列 1.3 新增的特性，没有重复列出它并不代表不用开。
- **强制支持不等于默认开启**：从 Vulkan 1.2 起，规范要求所有图形显卡都必须支持 timeline 信号量，但这只意味着查询结果必为 `true`，不代表创建设备时自动帮你启用了。
- **驱动放行不等于代码合法**：Vulkan 规范里的合法用法条款（VUID）默认由应用程序自觉遵守，显卡驱动为了性能通常不会在运行时逐条拦截。早期测试探针里没开这些特性也能在 RTX 2060 上跑通，只说明 NVIDIA 驱动当时没拦，并不说明删掉启用代码是合法的——真正负责查违规的是验证层。

显式开启这些开关的运行开销是零（只多传一个结构体和布尔值），却能让设备依赖一目了然，也能让验证层在真正写错时当场报警；3.3 阶段用到的 descriptor indexing（描述符索引）特性同样在 `Vulkan12Features` 里，沿用完全相同的做法。

### 本项目在 3.2.4 的四步落地方式

按照《[施工计划 §3](../施工计划：Bindless起步五段拆解.md)》的拆解，timeline 信号量在上传链路里承担四项职责：

1. **发完成票据**：一整批上传对应一段 staging 空间和一次 transfer 队列提交；提交成功后让 GPU 把信号量推进到递增的票据号（例如 10、20、30）。空批直接跳过不提交，中途失败绝不提前推进票据号。
2. **建立 GPU 侧绘制依赖**：图形队列提交绘制命令时，在等待列表里填上这批数据的票据号，等待阶段设为 `VERTEX_INPUT`（确保顶点着色器真正读取显存前，拷贝已经完毕）。CPU 配好参数就直接返回，不原地卡住。如果传输和图形分属不同队列族，独占资源还要配对做 release / acquire 所有权交接；同队列族虽然省去所有权交接，但内存依赖依然不能少。
3. **精准回收与复用资源**：staging 槽位和传输命令缓冲只要等到对应的上传票据完成就能复用；被覆盖的显存目标区间则要等到“图形渲染最后一次使用完毕”再回收。CPU 侧随时用 `vkGetSemaphoreCounterValue` 查进度，实在需要复用槽位时再用 `vkWaitSemaphores` 精准等它完成。
4. **程序退出时彻底排空**：退出销毁一切 GPU 资源前，用 CPU 等待所有在飞工作全部结束——这才是 CPU 阻塞等待的合法用武之地。

## 二、它和 CPU 原地阻塞到底差在哪

### 两种同步方式的对比

参考项目 `frenderer` 采取的是最简单的阻塞写法：每上传一个子网格，就提交拷贝并调用一次 `device_wait_idle`，等整张显卡完全闲下来再继续，一帧下来可能卡住多次。这里的**等待发生在 CPU 上**，CPU 和 GPU 轮流干活、彻底串行。

而在我们的 3.2 方案里，`flush_uploads` 提交完上传批次后，只是给紧接着的图形提交挂上一个“等票据号到达”的条件就立刻返回。**等待发生在了 GPU 队列内部**——只要数据还没拷完，图形队列自己停在 `VERTEX_INPUT` 之前等，CPU 线程照常往前跑下一帧逻辑。

| 对比维度 | CPU 阻塞等待（`frenderer`） | GPU 队列进度等待（本项目 3.2.4） |
|---|---|---|
| 谁在等 | CPU 原地卡住 | GPU 图形队列内部按值等待 |
| 上传与渲染关系 | 彻底串行，互相干等 | 可以同时在飞，只在真正读数据前对齐 |
| 等待粒度 | 整张显卡全部停空（`wait_idle`） | 精准到“第 N 批上传数据” |
| 性能目标 | 每子网格两次 `wait_idle`（我们要超越的基线） | 正常上传路径上零逐资源/逐批 `wait_idle` |

### 为什么只用 binary 信号量和 fence 搞不定

- **binary 信号量表达不了连续进度**：一个 binary 信号量在被等完之前不能再被 signal 一次；但上传流水线经常会有第 N 帧、第 N + 1 帧、第 N + 2 帧的多批数据同时在飞，需要 10 → 20 → 30 这种单调递增的进度号。用 timeline 时，渲染侧只要“等 20”，就一次性保证前两批全都到了，不用维护一堆零散对象。
- **fence 没法挂在 GPU 队列之间**：fence（栅栏）只能让 CPU 等待某一次 GPU 提交完成，没法表达“让 GPU 的图形队列去等 GPU 的传输队列”。
- **退回单队列族也免不了显式依赖**：即便传输和图形落在同一个队列族，两次提交也只保证按顺序启动，并不自动保证前一次拷贝写进显存的数据已经刷新到后一次绘制可见的缓存域，所以仍然需要显式同步依赖。

### 注意：并不是任何地方都不能阻塞

我们淘汰的是**“把 `wait_idle` 当成日常上传的同步手段”**，而不是全面禁用 CPU 等待。在显存池扩容迁移、窗口缩放重建交换链、程序退出销毁资源这三类低频维护动作里，CPU 主动等 GPU 把在飞任务清干净反而是最安全、最合理的做法。

### 与 D3D12 的对应关系

如果你熟悉 D3D12，timeline 信号量对应的其实就是原生的 `ID3D12Fence`：`Signal(value)` 推进进度，GPU 侧调用 `CommandQueue::Wait(fence, value)` 等待，CPU 侧用 `GetCompletedValue()` 查进度或 `SetEventOnCompletion(value)` 等待。`frenderer` 相当于每画一个网格就让 CPU 等一次的 D3D11 风格写法，而我们的 3.2.4 则是标准的进度值流水线。

## 三、现代商业引擎是怎么做的

### 图形 API 的演进脉络

- **D3D11 / OpenGL 时代**：`UpdateSubresource` 和 `glBufferSubData` 把中转拷贝藏在驱动黑盒里，应用拿不到独立的拷贝队列和进度号，很难做出真正的异步流水，早期渲染器普遍走阻塞式同步，`frenderer` 就是那个时代的典型缩影。
- **D3D12（2014）**：从第一版起就把独立 copy queue（拷贝队列）和带进度值的 fence 做成一等公民，推动商业引擎全面转向流水化上传。
- **Vulkan 1.2（2020）与 1.3（2022）**：Vulkan 1.2 把 `VK_KHR_timeline_semaphore` 收编进核心，并在规范的 Feature Requirements 清单（Vulkan-Docs v1.3.289 `VK_VERSION_1_2` 分支）中设为强制支持（除嵌入式安全版 Vulkan SC 1.0 外，所有图形实现都必须支持）；Vulkan 1.3 延续了这一要求（使用时仍需显式启用）。至此，主流现代图形 API 的同步模型全面对齐。

### 现代引擎通用的四件套

虽然具体封装不同，但现代商业引擎在资源上传上都收敛到了同一套架构：

1. **专用拷贝通道**：D3D12 的 copy queue、Vulkan 的 transfer 队列、Metal 的独立 queue，把数据搬运和画面渲染拆到不同通道。
2. **后台异步上传线程**：像 Unreal 的 async upload 和 Unity 的流送系统，由专门的 CPU 线程在后台整理并打包上传批次，不卡主渲染线程。
3. **单调进度值原语**：每批上传推进一个进度值，GPU 渲染队列按值等待，CPU 随时读进度来回收中转空间或触发限流。
4. **资源状态机**：未传完先用占位资源顶上，传完再平滑切换到正式资源，并按每帧时间预算控制上传流量。

按公开资料来看各家的宏观落法：

- **Unreal Engine**：UE5 把 RHI 渲染硬件接口显式拆成 graphics / compute / copy 多条管线（`FRHIPipeline`），后台上传线程把资源打包进 copy 队列并推进 fence value，各个渲染通道之间的屏障和图像布局切换则由 RDG（Render Dependency Graph）统一插入。
- **Unity**：底层由 GfxDevice 抽象出各平台后端，D3D12 后端同样走 copy queue 加 fence value；mipmap streaming、Unity 6 的 GPU Resident Drawer 背后都是 upload heap 攒批、推进进度、GPU 按值等待，像 `AsyncGPUReadback` 这类异步回读接口也天然依赖进度值等待语义。

### 三代方案横向对照

| 维度 | `frenderer` | 本项目 3.2 | 现代商业引擎 |
|---|---|---|---|
| 等待发生在哪 | CPU 原地阻塞（每物体两次 `wait_idle`） | GPU 队列按票据值等待 | GPU 队列按 fence value 等待 |
| 打包粒度 | 无合批，逐资源立即提交 | 每帧合为一批、发一张票据 | 后台线程按帧预算攒批 |
| CPU / GPU 并行度 | 完全串行 | 上传与渲染并行在飞 | 多线程全流水并行 |
| 留待后续补齐的模块 | — | 后台上传线程、资源状态机、每帧流送预算（步骤 4 起） | — |

把整条因果链串起来看，我们的选型其实环环相扣：**目标要求连续加载零 `wait_idle` → 禁止 CPU 原地干等 → 把等待搬进 GPU 队列 → 需要跨提交同步 → 多批在飞需要单调进度语义 → 最终落到显式启用的 timeline 信号量与 `synchronization2`**。

## 四、验证边界与历史注记

- 早期验证用的 `ash_renderer/examples/timeline_probe.rs` 探针仅作为驱动行为观察记录（已于后续提交退役），由于当年跑探针时未开启验证层、也未显式启用 `synchronization2`，它不构成规范合规证据；合规验收一律以开启验证层且目标路径零警告零报错为准（详见《[已实现缺陷与修复验收](已实现缺陷与修复验收.md)》）。
- 验收时需同时覆盖同队列族与跨队列族两条依赖路径；本机硬件触发不到的回退分支，在测试报告里必须如实注明未实测。
- 注：撰写本篇机制笔记时（步骤 3.2 初期），开发机尚未安装 Vulkan SDK 验证层（启动日志明确报找不到 `VK_LAYER_KHRONOS_validation`）；缺验证层环境绝不能当作“无告警通过”，装好 SDK 开启验证层是进入 3.3 之前的必过门槛。
