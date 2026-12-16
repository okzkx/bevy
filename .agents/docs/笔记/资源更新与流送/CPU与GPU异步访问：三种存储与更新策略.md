# CPU 与 GPU 异步访问：三种存储与更新策略

场景里某个物体换了网格。上传链路先在对象表里分出一个新槽位，把新槽号登记进实例记录表，同时把旧槽位先留在原地不回收；接着把 48 字节的新记录塞进 `staging`（中转缓冲），交给拷贝队列拷进那块 6 MiB 的纯显存对象表，图形绘制提交则挂上等待这次上传票据（`timeline` 信号量编号）。注意这里有两个时间差：新槽号虽然已经登记出去了，但 GPU 要等到上传票据满足才能读到新记录；而就算上传完成了，旧槽也还不能马上放回空闲列表，必须等所有可能正在读旧槽的绘制提交彻底结束后，才能安全复用。

**CPU 往显存写数据时，三种更新策略解决的都是同一个核心冲突：下一次写入会不会覆盖掉 GPU 还没读完的旧字节。**

Vulkan 把这种“后写覆盖了前面的未完成读取”叫做 **WAR 冒险**（Write-After-Read hazard）。`HOST_VISIBLE`（CPU 可直接映射读写的内存属性）只管 CPU 能不能写，flush 和信号量只管 GPU 什么时候能看到新内容，两者都不能替代“旧的 GPU 读取结束了没有”这个判断。Vulkan 不会帮你拦住 WAR 冒险：只要一块缓冲正在被某条已提交但未完成的命令缓冲读取，在对应 `VkFence` 发出完成信号之前，CPU 往同一段地址覆写就是未定义行为。

## 1. 先拆开三个问题：写在哪、何时可见、旧读者何时离开

把 CPU 写、GPU 读这件事拆成三个独立问题，每一项都不能互相替代：

| 问题 | 本工程对应手段 | 单靠它能不能防止读写撞车？ |
|---|---|---|
| 新数据写在哪块地址 | 单表的新槽位、当前帧槽的独立缓冲，或等排空后重建的新目标 | 只决定碰不碰同一段地址，必须配合回收或等待规则 |
| CPU 写完何时对 GPU 可见 | `HOST_VISIBLE` 非一致内存自动 flush；走 staging 拷贝则靠上传票据让图形队列等待并加内存依赖 | **不能**证明上一轮 GPU 读取已经结束 |
| 旧读者何时彻底离开 | 当前帧槽的 `fence`、全部未完成帧的 `fence`，或 `device_wait_idle` | 能证明什么时候可以安全覆写或销毁，但不负责非一致内存的 flush |

本工程里 `BufferRole::Storage` 只把 `HOST_VISIBLE` 当作必需属性，把 `HOST_COHERENT`（自动一致，写完无需手动刷缓存）当作偏好项。如果硬件分配到的是非一致内存，`GpuBuffer::write` 会在写入后按 `nonCoherentAtomSize` 对齐自动调用 flush，`read` 则在读取前自动调用 invalidate。记住分工：**`fence` 管执行结束（并发安全），flush / invalidate 管缓存可见性。** 本工程同时在 GPU 里执行的并发帧数为 2（`MAX_FRAMES_IN_FLIGHT = 2`）。

## 2. 方式一：只建一块固定大缓冲，改哪条就给哪条换新槽

**对象表的显存缓冲全工程只有一份，但同一物体在修改瞬间可以旧记录、新记录同时存在。** 它绝不是“对着同一份内存随便原地覆写”，安全完全来自**写新槽发布 + 旧槽延迟回收**。对象表容量 131,072 条，每条 48 字节，共 6 MiB `DEVICE_LOCAL` 纯显存；两帧的 set2 b0 都绑定这一块缓冲，对象增删改查时描述符本身纹丝不动。

在 Vulkan 里的实现形态非常干净：单个 `VkBuffer` 配固定的 `VkDescriptorSet`，新旧两条记录只是同一块缓冲里的两个不同偏移，不用换绑定，也不需要 `vkDeviceWaitIdle`。因为是 `DEVICE_LOCAL` 显存，写入走 `staging` 加 `vkCmdCopyBuffer`。

![同一块对象表内的旧记录槽与新记录槽并存，回收旧槽必须等旧绘制结束](../_assets/cpu-gpu-object-versioning.png)

图中的槽 17 和槽 42 只是示意编号。当一个物体的网格句柄、网格内容票据或材质身份发生变化时，上传链先分一个新对象槽、把新槽号登记好，并把旧槽号放进延迟回收队列（代码里对应 `drain_graveyard`）；接着把 48 字节新记录放进 staging 批次拷进对象表，由图形提交等待上传票据。

这里最容易混淆的是两个完成点：**上传完成只保证新记录可以被读到，不等于旧槽可以立刻回收。** 旧槽必须等到所有可能读取它的未完成绘制提交都结束后，才能归还给空闲列表。分配和回收是两条独立的流程。另外，物体移动（改模型矩阵）或材质调参并不会触发换对象槽，它们走下面讲的方式二。

**适用场景**：记录整体比较稳定、表内能留出少量过渡空槽、希望维持固定的大表与描述符身份。代价是过渡期会多占一点槽位，且每次修改都要走上传批次并等延迟回收。对象表证明了一件事：CPU 和 GPU 异步并发时，并不一定要把整张 6 MiB 大表复制两份——这里短暂双份的只是**变动的那几条记录**。

## 3. 方式二：按并发帧槽各建一份，轮流等 fence 写入

**同一份逻辑数据在显存里建两份物理缓冲；CPU 每次只写已经等完 `fence` 的当前帧槽，GPU 同时继续安心读另一份。** 这是模型环、材质环、局部光源表 `LightStore` 和各类每帧 UBO 的做法。每个帧槽有各自独立的描述符集，指向自己这一槽的缓冲；录制命令时只需绑定当前帧对应的那套描述符集，不用在运行期反复改写描述符。

在 Vulkan 里的实现形态是：`N = MAX_FRAMES_IN_FLIGHT`（当前为 2）块 `VkBuffer`（封装为 `FrameRings`），配 `N` 套 `VkDescriptorSet`。往第 `i` 槽写数据前，先调用 `vkWaitForFences(fence[i])` 等这一槽上一轮提交完成；如果内存不是 `HOST_COHERENT`，`GpuBuffer::write` 会按 `nonCoherentAtomSize` 对齐补一次 `vkFlushMappedMemoryRanges`。**等第 0 槽时完全不需要等第 1 槽**，两槽互不干扰。

![两个独立帧槽交替写入，CPU 等当前槽完成，GPU 可以继续读另一槽](../_assets/cpu-gpu-frame-rings.png)

图里的 A、B 对应当前实现的帧槽 0 和帧槽 1。在 `draw_frame` 里，CPU 先调 `wait_for_slot` 等完当前槽上一轮提交的 `fence`，再写入本槽的各个环和 UBO；`fence` 只在真正提交命令前才重置。代价只是多花一份物理内存。

采用多份帧槽后，会自然冒出第二个问题：**一旦某条数据改了，怎么保证两份副本最终都拿到最新值？**

- **模型环与 LOD 变体表**：按帧槽分别记录待写项，哪一槽写完了才清哪一槽的待写记录。
- **材质环**：每帧把当前可见的唯一材质全量重算写入，天然每槽都是最新值。
- **局部光源表 `LightStore`**（`render/passes/lighting/resources/light_store.rs`，支持点光源和聚光灯，每槽 256 × 64 B = 16 KiB，两槽共 32 KiB）：每条脏行维护一个按帧槽独立的位图 `dirty_mask: u8`（第 `f` 位为 1 表示第 `f` 帧槽还没写入，初始全置 1）。`flush_dirty` 只有把本槽要写的所有行全部写成功后，才会清掉本槽对应的 bit；如果中间写入失败，位图原样保留供下帧重试。

为什么局部光源表要用“按槽位图”而不能简单记一个“剩余写次数 = 2”？因为如果只记次数，万一连续对同一个帧槽（比如槽 0）调用两次写入，次数减到 0 清掉记录后，槽 1 里留的就永远是旧值了。按帧槽记独立 bit 就彻底消除了这个隐患，哪怕重复刷新同一槽或中途写失败，另一槽的待写标记也绝不会丢。

**适用场景**：数据经常原地修改（物体每帧移动、灯光调参数），又不想频繁换槽号，且单份体积不大，适合拿双倍空间换常态零阻塞。别误以为方式二“每帧都要把整张表拷贝一遍”：模型环和光源表都是增量只写脏行，只有条数极少的材质环和每帧 UBO 才全量写。

## 4. 方式三：等 GPU 全部干完活，再原地修改或整体重建

**先把 GPU 上所有相关未完成的工作彻底排空，再放心地原地改数据、销毁旧资源或重建新资源。** 本工程里最典型的冷路径是窗口缩放（resize）后的整套屏幕资源重建。

具体实现在 `driver/resize.rs` 的 `rebuild_size_dependent`：先通过 `Swapchain::needs_rebuild` 判断尺寸是不是真的变了（窗口最小化或尺寸没变直接跳过）；确认需要重建后，在入口执行**唯一一次** `device_wait_idle()`，等所有未完成帧彻底退出，接着依次调用 11 项尺寸相关子系统（交换链、光追调试图、深度附件、Hi-Z 金字塔、Bloom/SMAA 后处理、G-buffer、光源分簇、SSAO、反射、阴影遮罩、GI 屏幕链）的无重复等待重建接口（`*_idle` / `resize_idle`）。

```text
旧绘制 / 传输提交尚在运行 → device_wait_idle → 队列全部空闲
                                          → 销毁旧资源 / 创建新资源并重写描述符
                                          → 后续帧按新尺寸重新录制
```

**这套做法绝不适合拿来每帧改灯光或物体位置**：全设备等待会把 CPU 和 GPU 的并行彻底打断，`swapchain/mod.rs` 的注释里估算单次真重建大约在 60 ms 量级，只适合窗口缩放或切换全局规格这类低频操作。另外，如果只需要等某几批相关提交，也可以只等对应的 `VkFence`，`device_wait_idle` 只是冷路径上最省事的粗粒度实现。

**注意窗口系统（WSI）边界**：`device_wait_idle` 只保证已经提交进 GPU 队列的渲染和传输工作都做完了，**并不自动证明操作系统的呈现引擎已经消费完交换链的 `render_finished` 信号量**。交换链重建和呈现信号量的安全复用必须按 `render/core/device/swapchain/mod.rs` 与帧提交路径单独校验，不能把 `device_wait_idle` 当成万能安全证明。

## 5. 横向对照：怎么选策略，以及常被混淆的几个概念

上面三种策略只覆盖**CPU 写入侧**；GPU 自己写、自己读的表（例如 SCGI 表面缓存大表）归在 [Buffer 形态总表](Buffer形态总表.md) 的 II 类形态里。先把 CPU 侧三种策略并排对比：

| 维度 | 方式一：单表换新槽 | 方式二：按帧槽建多份 | 方式三：等排空后改或重建 |
|---|---|---|---|
| 物理布局 | 一块固定缓冲，新旧记录短暂并存 | 每并发帧一份缓冲 + 各自描述符集 | 一份当前资源，改动前先排空旧使用 |
| CPU 准备与 GPU 读取能否并行 | 能（旧槽不动，新槽走上传） | 能（写当前槽，GPU 读另一槽） | 准备阶段可并行，改动和拆旧必须等安全点 |
| 常态代价 | 预留少量过渡槽、上传票据与延迟回收 | 多占一倍显存、按槽追踪脏数据同步 | 安全点阻塞并行，仅冷路径可接受 |
| 本工程例子 | `InstanceTable` 对象表、`MeshPool` 区间回收 | `LightStore`、模型环、材质环、每帧 UBO | 窗口缩放重建交换链及 11 项屏幕资源 |
| 核心防线 | 旧绘制未结束前绝不复用旧槽 | 写前等当前槽 fence，确保所有槽都收到更新 | 等待范围覆盖全部在用提交，按正确依赖反序拆除 |

**同一个子系统里，多种策略常常并存。** 以 SCGI 表面缓存 `SurfaceCacheTable`（`render/passes/gi/resources/table.rs`，详见 [02-Volume与cell格子系统](../SCGI/02-Volume与cell格子系统.md)）为例，一个结构体里就同时出现了三种形态：

- `cell_patch` 和 patch 各表是单份 `DEVICE_LOCAL` 缓冲，由 GPU 自己管换槽和回收（[Buffer 形态总表](Buffer形态总表.md) 的 II-2）；
- `ubos`（320 B）和 `gi_lights`（16 KiB）是 `FrameRings` 双帧槽（方式二）；
- 通过 BRP 修改体素分辨率、级联数或池容量时，走 `device_wait_idle` 后整组重建（方式三，`remote/features/gi.rs`）。

因此不能笼统地说“某个模块用哪种策略”，必须具体到每一个 binding 去看。

最后厘清两个最常见的概念错配：

- **内存属性、写入媒介、防覆盖机制是三件互不推导的事**：是否 `HOST_VISIBLE` 决定 CPU 能不能直接映射写；用映射直写、`staging` 拷贝还是 `vkCmdUpdateBuffer` 决定字节怎么送到 GPU；而 `fence`、换槽延迟回收或 `device_wait_idle` 才决定旧读者走了没有。把缓冲改成 `HOST_VISIBLE` 并不能解决竞态。
- **`vkCmdUpdateBuffer` 不是第四种防冲突策略**：它只是一种把字节送进显存的命令媒介。即使单份缓冲走 staging 或 `vkCmdUpdateBuffer`，只要往**同一地址原地覆写**，依然必须先保证旧读取已结束或建立正确的管线顺序——光加一条“写完给后面 shader 读”的屏障，挡不住之前已经提交、还在读旧数据的命令。

## 6. 在代码里快速定位一份缓冲的更新策略

面对仓库里任意一块缓冲，看三处代码就能立刻判清它走哪套机制：

1. **看字段类型**：是单份的 `GpuBuffer` / `ResidentBuffer`，还是多份的 `FrameRings`（方式二）或 `FrameParity`（GPU 奇偶乒乓）。
2. **看描述符绑定**：创建描述符集时，绑的是固定句柄 `self.x.buffer()`，还是随帧槽切换的 `self.x.raw(frame)`。
3. **搜写入调用点**：全局搜索 `.write(` 或拷贝目标——只在建表时初始化（或 `cmd_fill_buffer` 清零）说明运行期归 GPU 写；每帧 `draw_frame` 写说明是方式二；只在 `rebuild` / `resize` 路径改说明是方式三。

定位出来之后，再拿四个问题复核一遍安全性：

1. 谁真正拥有这块缓冲？描述符是指向固定缓冲，还是随帧槽切换？
2. 这次写入落在哪段字节偏移？有没有尚未完成的 GPU 命令正在读这段地址？
3. 哪把 `fence`、哪个上传票据或空闲点分别证明了“旧读者已走”和“新数据已到”？有没有把两者混为一谈？
4. 旧槽位或旧资源什么时候允许复用或销毁？如果有多份物理副本，是否每一份都会稳定收到最新值？

## 来源

- 阅读笔记起点：[地基：光源表为什么两份](../../阅读路线/地基.md#八光源表为什么两份)
- 方式一实现：`ash_renderer/src/render/resident/tables/instance_table.rs`、`driver/upload/`（`mod.rs`、`reclaim.rs`、`batch.rs`）、`render/core/device/transfer/uploader.rs`
- 方式二实现：`ash_renderer/src/render/passes/lighting/resources/light_store.rs`（按帧槽位图脏追踪）、`scene/mechanism/assets/instance_ledger.rs`、`driver/drawlist/assemble.rs`、`driver/render_loop/draw_frame.rs`、`render/frame/frame_pool.rs`、`record_frame.rs`、`render/core/device/buffer/allocation/buffer_role.rs`、`gpu_buffer.rs`
- 方式三实现：`ash_renderer/src/driver/resize.rs`（单次 `device_wait_idle` 统一重建 11 项子系统）、`render/core/device/swapchain/mod.rs`
- 混合形态实例：`ash_renderer/src/render/passes/gi/resources/table.rs` + [02-Volume与cell格子系统](../SCGI/02-Volume与cell格子系统.md) + [Buffer 形态总表](Buffer形态总表.md)
