# Barrier 家族：附带的状态操作、三种屏障与常见配置

这篇文档是步骤 3.4 的同步工具手册，和[GPU 同步策略](GPU同步策略：以record_frame为例——进场屏障、提交等待与流水线阶段.md)互相配合：那一篇按时间顺序带大家走完一整帧的所有同步点，这一篇专门讲清楚 **Barrier（内存屏障）** 本身——它为什么能改变资源状态、Vulkan 里有哪三种屏障、常见场景该怎么填参数，以及项目里到底插了哪些屏障。贴图和缓冲搬运的显存路径另见步骤 3.2 的[Buffer 与 Staging 上传](../3.2-buffer侧上传/Buffer与Staging上传：三跳路径与内存堆拓扑.md)与[Uploader 搬运机制](../3.2-buffer侧上传/Uploader：搬运收口、完成票据与frenderers对照.md)。本文以步骤 3.4 代码为锚点（当时位于 `vulkan/frames.rs` 和 `vulkan/uploader.rs`，现已整理至 `ash_renderer/src/render/frame/record_frame.rs`、`core/device/barrier/` 和 `core/device/transfer/uploader.rs`）。

**Vulkan 里的屏障不只是“拦住后面命令别抢跑”的被动路障，而是“顺序依赖声明 + 附带的资源状态操作（例如切换图像布局或移交队列所有权）”的合体；前后的流水线阶段范围，正好把这次状态操作稳稳夹在安全的时间窗口里。**

## 1. 屏障为什么能顺带改变资源状态

很多人刚开始学 Vulkan 会有个疑问：屏障不是管同步的吗，为什么“图像布局转换（`oldLayout → newLayout`）”也要塞进屏障里？

倒过来想立刻就通了：**图像布局转换本身，就是一次对这张图像的写操作**。所谓图像布局（layout），是告诉 GPU“这张图接下来要给谁用，数据该按什么内部形态摆好”——给拷贝引擎用是一套形态，给着色器采样是一套形态，给光栅输出单元（ROP）画画又是一套形态，交给屏幕呈现还是另一套形态。在显卡硬件里，布局转换有时只是改一下内部标记，有时则真的需要做压缩数据解压或显存重排。

既然布局转换本质上是一次写操作，它就必须和之前的读写、之后的读写严格排好先后顺序——而排序正是屏障的本职工作。如果 Vulkan 把“切换布局”做成一个独立命令，开发者每次切布局还得手动在它前后各加一道屏障；把布局转换直接焊进屏障里，就能让屏障前后的作用域直接保护这次转换，一步到位。

当 GPU 执行到一条屏障命令时，会按顺序干四件事：

1. **等待前半段收尾**：等 `srcStage` 指定的流水线阶段里的前置操作全部执行完毕。
2. **执行附带的状态变更**：对图像屏障来说，就在这里执行 `oldLayout → newLayout` 布局转换（或队列所有权转移）。
3. **完成缓存可见性同步**：把 `srcAccess` 产生的写入从硬件缓存写回共享显存（flush），并让后续阶段对应的缓存失效（invalidate），确保 `dstAccess` 能读到最新数据。
4. **放行后半段开工**：允许 `dstStage` 指定的后续流水线阶段继续执行。

这也直接解释了步骤 3.4 里 D6 缺陷的根因：交换链图像在开始绘制前要做布局转换，既然转换是一次写操作，它的 `srcStage` 就必须落在“到图信号量”卡住的阶段里（详见[GPU 同步策略](GPU同步策略：以record_frame为例——进场屏障、提交等待与流水线阶段.md)第 3.3 节），绝不能跑到等待范围外面提前动这张图。

## 2. 三种屏障，以及两个容易混淆的相关概念

在 Vulkan 里，一条 `vkCmdPipelineBarrier` 命令同时接收三个数组，分别对应按作用范围分档的三种屏障（比如 `record_frame` 里传的 `&[]`、`&[]`、`&[image_barrier]` 就是只用第三种）：

| 屏障类型 | 作用范围 | 独有字段 | 适用场景 |
|---|---|---|---|
| 全局内存屏障（Memory Barrier） | **全部资源** | 无 | 写操作来源杂、波及资源多时统一同步（如计算着色器批量产出后）；步骤 3.4 未用到 |
| 缓冲屏障（Buffer Memory Barrier） | 单个 `VkBuffer`（可限定偏移与长度） | 源/目标队列族号 | 缓冲拷贝后的读写排序、跨队列族移交缓冲所有权 |
| 图像屏障（Image Memory Barrier） | 单张 `VkImage` 的指定子资源范围（mipmap / 切片） | **`oldLayout` / `newLayout`** + 源/目标队列族号 | 一切需要切换图像布局、或按图像粒度同步的场景 |

这里有两个顺带记住的边界概念：

- **`subpass dependency`（子通道依赖）**：传统 RenderPass 里在子通道之间写的同步规则，字段和屏障完全同构；本项目启用了 Dynamic Rendering（动态渲染），等于把声明式的子通道依赖换成了自己往命令流里显式插屏障。
- **`synchronization2`**：Vulkan 1.3 引入的新一代同步接口，底层语义完全一致，只是结构体和掩码更细。本项目步骤 3 定案不启用它，避免两套写法混用，读文档时忽略它的 2 版变体即可。

## 3. 常见屏障配置速查表

与其死记硬背各种组合，不如抓住一句最实用的填表法则：**`src` 报“前面谁刚写完了什么”，`dst` 报“后面谁马上要读或写什么”**。

特别要记住 **`oldLayout = UNDEFINED`** 的含义：它表示“这张图以前存的旧内容作废不要了”。一旦这样声明，驱动就不必费力保留或搬运旧像素，转换开销趋近于零——这也是很多“渲染前屏障”可以把 `srcAccess` 留空且完全合法的唯一前提。

| 常见场景 | 阶段 `src → dst` | 访问掩码 `src → dst` | 图像布局变化 | 代码参考（3.4 锚点） |
|---|---|---|---|---|
| 颜色画布渲染前（丢弃旧画面） | 写颜色 → 写颜色 | 空 → `COLOR_ATTACHMENT_WRITE` | `UNDEFINED → COLOR_ATTACHMENT_OPTIMAL` | `frames.rs:376` |
| 深度图渲染前（上帧已由栅栏等完） | 深度测试 → 深度测试 | 空 → `DEPTH_STENCIL_ATTACHMENT_WRITE` | `UNDEFINED → DEPTH_STENCIL_ATTACHMENT_OPTIMAL` | `frames.rs:403` |
| 颜色画布上屏前（交给呈现引擎） | 写颜色 → 管道底 | `COLOR_ATTACHMENT_WRITE` → 空 | `COLOR_ATTACHMENT_OPTIMAL → PRESENT_SRC_KHR` | `frames.rs:553` |
| 新贴图上传前（无旧内容） | 管道顶 → 传输 | 空 → `TRANSFER_WRITE` | `UNDEFINED → TRANSFER_DST_OPTIMAL` | `uploader.rs:381` |
| 贴图上传后（转为可采样） | 传输 → 管道底 | `TRANSFER_WRITE` → 空 | `TRANSFER_DST_OPTIMAL → SHADER_READ_ONLY_OPTIMAL` | `uploader.rs:447` |
| 同批次缓冲写后读 | 传输 → 传输 | `TRANSFER_WRITE → TRANSFER_READ` | 无（缓冲没有布局） | `uploader.rs:470` |
| 缓冲写入 → 图形读取（同族） | 传输 → 顶点输入 / 片元 | `TRANSFER_WRITE` → 顶点读 / `SHADER_READ` | 无 | 已退役探针 `memory_probe` |
| 离屏渲染 → 下一阶段采样（后续常用） | 写颜色 → 片元着色 | `COLOR_ATTACHMENT_WRITE → SHADER_READ` | `COLOR_ATTACHMENT_OPTIMAL → SHADER_READ_ONLY_OPTIMAL` | 后处理 / UI 离屏标准写法 |
| mipmap 逐层生成 | 传输 → 传输 | `TRANSFER_WRITE → TRANSFER_READ` | `TRANSFER_DST → TRANSFER_SRC`（逐层） | 本阶段仅 mip0，暂未用到 |
| 跨队列族所有权移交（`EXCLUSIVE`） | 各自按操作填 | 写掩码 → 空（规范忽略 `dst` 访问） | 缓冲无 / 图像可顺带切布局 | `uploader.rs:504` |

## 4. 步骤 3.4 项目的屏障总清单

统计一处 `cmd_pipeline_barrier` 调用点算“一道”（循环里的一处按逐张图展开后会录成多条命令）。步骤 3.4 时期，**生产代码里一共有 7 道屏障**；另外还有 **12 道来自前期验证探针**（`memory_probe` / `upload_probe` / `image_probe` / `bindless_probe`，已于提交 `5edb4275a` 随探针代码整体退役）。

把历史合计的 19 道屏障按附带操作分类，会发现一个很直观的规律：

- **带布局转换的 11 道**：全部是图像屏障。
- **带队列所有权移交的 3 道**：用于跨队列族测试或预留路径。
- **纯读写依赖的 5 道**：全部是缓冲屏障。

图像屏障全部带布局转换并非巧合——它们全插在不同用途的切换点上（拷贝要求 `TRANSFER_DST`，采样要求 `SHADER_READ_ONLY`，画画要求附件布局），只要用途一变，布局状态就必须跟着切一步。而缓冲没有布局概念，屏障自然只剩“读写依赖”和“队列所有权”两件事。当然，同一布局下的纯依赖图像屏障（比如逐层生成 mipmap 或计算着色器反复读写同一张存储图像）在 Vulkan 里同样合法常见，只是步骤 3.4 还没用到。

### 生产代码里的 7 道屏障明细

| 插入位置（3.4 锚点） | 类型 | 阶段 `src → dst` | 访问掩码 `src → dst` | 图像布局变化 | 这道屏障在保什么 |
|---|---|---|---|---|---|
| `frames.rs:376`（每帧） | 图像 | 写颜色 → 写颜色 | 空 → `COLOR_ATTACHMENT_WRITE` | `UNDEFINED → COLOR_ATTACHMENT_OPTIMAL` | 切到可写布局；`src` 设在写颜色阶段，确保布局转换排在到图信号量等待之后（防与呈现引擎最后一次读取冲突）；`dst` 对齐后续清屏写 |
| `frames.rs:403`（每帧） | 图像 | 深度测试 → 深度测试 | 空 → `DEPTH_STENCIL_ATTACHMENT_WRITE` | `UNDEFINED → 深度附件可写` | `src` 无需等本帧前文，因为帧首栅栏已保证上一帧彻底用完这张深度图；配合清屏 `CLEAR` 使用；因 `storeOp` 为 `DONT_CARE`，画完无需出场屏障 |
| `frames.rs:553`（每帧） | 图像 | 写颜色 → 管道底 | `COLOR_ATTACHMENT_WRITE` → 空 | `COLOR_ATTACHMENT_OPTIMAL → PRESENT_SRC_KHR` | 等颜色全部写完、刷新写入缓存使呈现引擎可见，并切换到屏幕呈现专用布局 |
| `uploader.rs:381`（逐图） | 图像 | 管道顶 → 传输 | 空 → `TRANSFER_WRITE` | `UNDEFINED → TRANSFER_DST_OPTIMAL` | 新图无旧内容，低开销切到拷贝目标布局，满足 `vkCmdCopyBufferToImage` 的布局要求 |
| `uploader.rs:447`（逐图） | 图像 | 传输 → 管道底 | `TRANSFER_WRITE` → 空 | `TRANSFER_DST_OPTIMAL → SHADER_READ_ONLY_OPTIMAL` | 等拷贝完成、把写入数据刷新到显存使其可见、切到着色器只读布局；`dst` 留空，真正的读取依赖由图形队列等待上传票据建立；双族 `CONCURRENT` 共享，队列族号填 `IGNORED` |
| `uploader.rs:470`（逐源池） | 缓冲 | 传输 → 传输 | `TRANSFER_WRITE → TRANSFER_READ` | 无 | 同一次提交内“池到池”搬家拷贝时，保证前一次写入完成后才允许后面读取 |
| `uploader.rs:504`（逐移交项） | 缓冲 | 传输 → 管道底 | `TRANSFER_WRITE` → 空（规范忽略 `dst`） | 无 | 跨队列族所有权移交的释放端（需在目标队列配对获取端）；本项目生产路径采用 `CONCURRENT` 模式，正常情况下列表为空，仅保留接口形状 |

## 5. 实例拆解：贴图上传前后的两道图像屏障

整个渲染器里屏障配合最紧凑的现场，就是把一张新贴图上传进显存：每张图都在传输队列的同一次提交里配了两道图像屏障。

![纹理上传的两道屏障](../_assets/barrier-anatomy-upload.png)

*上图画出了单张贴图在传输队列（transfer）命令流中的完整同步链：拷贝前用进场屏障把布局从“未定义”切到“传输目标”（旧内容丢弃，无需刷新缓存）；拷贝后用出场屏障等待写入完成、刷新写缓存并切到“着色器只读”；最后因消费者在图形队列、屏障无法跨队列覆盖，由完成票据（时间线信号量）把依赖传给图形队列。*

把这两道屏障分开看，职责非常干净：

- **上传前（`UNDEFINED → TRANSFER_DST_OPTIMAL`）**：纯粹为了满足 `vkCmdCopyBufferToImage` 的布局要求。因为新分配的贴图没有任何需要保留的旧像素，起点填 `UNDEFINED`，`srcAccess` 留空，几乎零额外开销。
- **上传后（`TRANSFER_DST_OPTIMAL → SHADER_READ_ONLY_OPTIMAL`）**：一次性完成三件事——`srcStage = TRANSFER` 保证拷贝彻底跑完；`srcAccess = TRANSFER_WRITE` 把写入数据从传输单元缓存刷新到共享显存（如果漏填这一项，阶段虽然等完了，着色器还是可能读到旧缓存里的脏数据）；同时把布局切换到着色器采样专用形态。因为传输队列里后面没有着色器要读它，`dstStage` 填管道底（`BOTTOM_OF_PIPE`）、`dstAccess` 留空，真正的跨队列同步交给提交末尾的时间线信号量。

**为什么不能把这两道合成一道 `UNDEFINED → SHADER_READ_ONLY_OPTIMAL`？** 因为布局是每个使用环节的强制前提：拷贝引擎只认 `TRANSFER_DST_OPTIMAL`，着色器采样只认 `SHADER_READ_ONLY_OPTIMAL`。一张图必须先变成拷贝目标让数据写进去，写完之后再变成着色器只读给采样器用，中间状态根本跳不过去。

## 6. 与 D3D12 / Unity 的对照与自测

对比其他图形接口能帮我们看得更透：

- **D3D12 的 `ResourceBarrier`**：只让你填状态转换（`StateBefore → StateAfter`），不需要手配阶段掩码和访问掩码（由运行时按状态机自动推导）；而且在 D3D12 里连缓冲也有 `ResourceState`，同样要写状态转换。Vulkan 把缓冲的布局概念彻底拿掉了，所以缓冲屏障只管依赖与队列所有权。
- **Unity**：在 `SetRenderTarget`、贴图上传等高层接口背后替你自动插好了同款屏障。裸写 Vulkan 把“布局、流水线阶段、访问掩码”全部拆开暴露出来，代价是每次都要自己配齐，换来的是每一步同步范围都能精确控制、避免过度停顿。

读完后可以用下面四个问题检验自己是否真的掌握了：

1. GPU 执行一条屏障时的四个步骤分别是什么？为什么布局转换必须放在屏障里面一起做？
2. 什么情况下 `srcAccess` 留空才是合法的？贴图上传前后的两道屏障里，哪一道可以留空，哪一道绝对不能留空？
3. 图像屏障比缓冲屏障多出来的核心字段是什么？为什么缓冲不需要这个字段？
4. 项目历史 19 道屏障（生产 7 道 + 已退役探针 12 道）按附带操作分成哪三类？为什么图像屏障全部带布局转换，而缓冲屏障全都不带？
