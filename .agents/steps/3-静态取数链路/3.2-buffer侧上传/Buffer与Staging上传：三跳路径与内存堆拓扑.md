# Buffer 与 Staging 上传：三跳路径与内存堆拓扑

刚接触 Vulkan 上传时，最容易冒出三个连环问题：staging（中转缓冲）到底算 Rust 内存还是 Vulkan 对象？带 `HOST_VISIBLE`（CPU 可见）的内存究竟长在哪块芯片上？为什么把模型和贴图送进显存不能一步到位？**核心答案其实很直白：staging 本身是一个正经的 `VkBuffer`，只是它绑定的物理内存位于主板系统内存，CPU 可以映射指针直接写入；而为了把数据送进独显高速显存，整个上传必须走完“Rust 堆内存 → staging 中转缓冲 → 显存池”这三跳，其中最后一跳的执行者已经从 CPU 换成了 GPU。**

> 说明：本文对照本机 RTX 2060 的 `vulkaninfo` 实测数据（Vulkan 1.4.357）与步骤 3 阶段源码（`vulkan/resources.rs`、`vulkan/uploader.rs`）拆解内存拓扑；现行模块位置见《[代码阅读路线](../../../docs/阅读路线/README.md)》。配套阅读：《[Uploader：批次打包提交、完成票据与 frenderer 对照](Uploader：搬运收口、完成票据与frenderers对照.md)》、《[GpuBuffer：契约、用法与 frenderer 三分法对照](GpuBuffer：契约、用法与frenderer三分法对照.md)》、《[Barrier 家族：处置载荷、三种屏障与常见形状](../3.4-管线与绘制/Barrier家族：处置载荷、三种屏障与常见形状.md)》。

## 一、为什么必须走三跳：两块芯片的优点不可兼得

独立显卡上有一个绕不开的物理现实：

- **显卡显存（VRAM）** 离 GPU 最近，渲染时带宽极高，但它不在 CPU 的寻址范围里，CPU 直接写不进去。
- **主板系统内存（DRAM）** CPU 原生就能直接写，但 GPU 要读它必须跨过 PCIe（主板连接 CPU 与显卡的总线），速度慢了一个量级，拿来每帧渲染肯定拖后腿。

既然“CPU 写得快”和“GPU 读得快”不在同一块芯片上，最稳妥的做法就是各干各最擅长的事，中间搭一块两边都够得着的中转地：

1. **第一跳（CPU 写中转）**：CPU 把整理好的网格或贴图字节从 Rust 堆内存拷贝（`memcpy`）到 staging 缓冲映射出的虚拟地址里。
2. **第二跳（GPU 搬进显存）**：GPU 的 transfer（传输）队列执行拷贝命令，把数据从系统内存里的 staging 缓冲一次性搬进显存里的缓冲池或贴图。
3. **之后所有帧**：GPU 渲染时只直接读取显存池，不再碰系统内存。

![Staging 上传的三跳路径](../_assets/staging-three-hop-path.png)

*图：数据上传的三跳路径。第一步由 CPU 写入映射好的系统内存，红色箭头一步改由 GPU 执行拷贝命令写入显存；内存标志只说明访问能力，物理位置取决于它落在哪个内存堆。*

staging 的使用模式是“CPU 写一次、GPU 读一次”，对渲染带宽没有任何要求，放在系统内存这一侧再合理不过。同时要区分清两个经常被混为一谈的概念：

- **`HOST_VISIBLE`**：只决定 CPU 能不能映射并读写这块内存；
- **`DEVICE_LOCAL`**：只决定这块内存是不是离 GPU 最近的高速显存。

这两个标志彼此独立，**一块内存物理上到底住在显存还是系统内存，最终由它分到的内存堆（memory heap）决定**，不能只靠标志猜。

## 二、本机内存堆实测：数据到底住在哪个堆里

在本机 RTX 2060 上运行 `vulkaninfo`，可以看到显卡向 Vulkan 暴露了三个物理内存堆，所有缓冲和贴图的归宿就由这三个堆决定：

| 内存堆 | 容量 | 堆标志 | 实际物理位置 | 本项目把什么放这里 |
|---|---|---|---|---|
| `heap[0]` | 5.81 GiB | `DEVICE_LOCAL` | **独立显卡显存**（CPU 不可直接访问） | 顶点/索引池、`GpuImage` 贴图、深度附件 |
| `heap[1]` | 31.95 GiB | 无 | **主板系统内存**（DRAM） | **staging 中转缓冲** |
| `heap[2]` | 214 MiB | `DEVICE_LOCAL` | **BAR 窗口**（显存中划出来允许 CPU 直写的一小块窗口） | 本项目不用 |

落到具体的内存类型（memory type）上：

- staging 会命中 `type[3]` 或 `type[4]`，都带有 `HOST_VISIBLE` 和 `HOST_COHERENT`（缓存自动一致），其中 `type[4]` 还多了一个 `HOST_CACHED`（CPU 侧可缓存，读写更快）。
- 显存池和贴图会命中 `type[1]` 或 `type[2]`（纯 `DEVICE_LOCAL`）。

代码里的 `MemoryContract` 会根据每个缓冲的角色（`BufferRole`）自动筛选最合适的内存类型，并把选中的编号打印进启动日志，方便随时核对。

## 三、不同显卡硬件下，还需要 staging 吗

要不要走中转缓冲，本质上取决于硬件的内存拓扑：

| 硬件拓扑 | 内存结构特点 | 实际上传路径 |
|---|---|---|
| 独立显卡（本机主力路径） | 显存与系统内存物理分开 | CPU 写系统内存 staging → GPU 拷进显存 |
| BAR 窗口（本机 `heap[2]`） | 同时带 `DEVICE_LOCAL` 与 `HOST_VISIBLE` | CPU 可以直接写进显存，但窗口只有 214 MiB 且走 PCIe 写入带宽有限，只适合小块更新或驱动内部使用，不适合用来传 14.7 MB 的大批贴图 |
| 核显 / 集成显卡（iGPU） | 统一内存，同一块 DRAM 既算 `DEVICE_LOCAL` 又算 `HOST_VISIBLE` | 理论上可以零拷贝，CPU 写完 GPU 就能直接用 |

本机自带的 214 MiB BAR 窗口正好说明了一件事：独显上不是绝对省不掉这一跳，只是对大批静态模型和贴图来说，直接走小窗口反而更慢、容量也吃紧，所以“CPU 写 staging + GPU 拷贝”依然是主力路线。

## 四、双槽轮转：不让 CPU 和 GPU 互相干等

staging 还有第二个重要价值——**把 CPU 写数据和 GPU 拷数据的节奏解耦**。

`Uploader` 里维护了两个轮换使用的 staging 槽位：当 GPU 的传输队列还在忙着拷贝第 N 批数据时，CPU 可以直接往另一个槽位里写第 N + 1 批数据，谁都不用傻等对方。

唯一需要检查同步的地方，是 CPU 轮转回到旧槽位、准备覆盖它的时候：先查一下该槽位上一批上传对应的完成票据（timeline semaphore，时间线信号量），如果 GPU 还没拷完，CPU 才在这里等它结束。这是整个上传流程里**唯一的一处 CPU 等待点**（详见《[Uploader 原理篇](Uploader：搬运收口、完成票据与frenderers对照.md)》）。

这里还藏着一个容易忽略的硬件兼容细节：如果程序跑在某台 staging 内存**不带 `HOST_COHERENT`** 的设备上，CPU 写完数据可能还停留在 CPU 自己的缓存里，必须手动调用 `vkFlushMappedMemoryRanges` 把数据刷出去，GPU 才能读到正确内容。`GpuBuffer::write` 内部已经自动包进了这一步——虽然本机命中的类型自带 `HOST_COHERENT`（调用时会自动跳过），但保留这道保护，代码就不必赌“所有机器都跟本机一样”。

## 五、与 Unity、D3D12 和 frenderer 的对照

| 本项目做法 | 业界或其他实现对应物 | 核心区别 |
|---|---|---|
| staging 缓冲 + `vkCmdCopyBuffer` | D3D11 `UpdateSubresource` / D3D12 `UploadHeap` + `CopyQueue` | D3D11 和商业引擎把三跳打包成了一个接口调用，底层原理一样 |
| staging 双槽轮转 | 引擎的流送上传池 | 结构相同，我们把槽位数显式做成了可配参数（当前为 2） |
| `MemoryContract` 按角色选内存 | D3D12 Heap 类型 / Unity 内存持久性标志 | 都是“按用途决定选哪种内存” |
| `frenderer` 的临时 `RenderBuffer` | 每次用完即弃并原地等 GPU 空闲 | 同样走 staging，但没有轮转槽和完成票据，详见 Uploader 对照篇 |

## 自测三问

读完后可以试着不翻回去回答下面三个问题：

1. 三跳路径里哪一跳的执行者是 GPU？这一跳的源对象和目标对象分别是什么 Vulkan 对象？
2. 本机的 staging 缓冲实际落在哪个内存堆里？为什么不用 214 MiB 的 BAR 窗口当贴图上传的主力路径？
3. 如果某台设备上选中的 staging 内存不带 `HOST_COHERENT`，CPU `memcpy` 写完之后还差哪一步才能让 GPU 看到最新数据？
