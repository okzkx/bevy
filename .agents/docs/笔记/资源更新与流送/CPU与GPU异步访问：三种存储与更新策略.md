# CPU 与 GPU 异步访问：三种存储与更新策略

一个物体的网格换了。上传链先在对象表里分配一个新槽，把新槽号登记出去，旧槽留在一旁不回收；48 B 的新记录随后进 staging 批次，由 transfer 拷进那张 6 MiB 的常驻对象表，图形提交等上传票据。此时新槽号已经发布，GPU 却还读不到新记录——真正的读取要等上传票据满足。上传完成也只保证新记录可读，旧槽仍不能马上还：必须等所有可能读它的在飞 draw 结束，才回到空闲列表。

**三种策略解决的是同一个冲突：下一次写入会不会覆盖尚在被 GPU 读取的字节。** Vulkan 把这个冲突叫 **WAR 冒险**（write-after-read hazard，后写的字节覆盖了前面还在被读的字节）。`HOST_VISIBLE` 只决定 CPU 能不能直接写，提交与可见性机制决定 GPU 何时看到内容，两者都不能代替“旧读结束没有”的判断。Vulkan 不会替你挡 WAR 冒险：一段 buffer 从被某条已提交的命令缓冲读取，到那条提交 retires（`VkFence` 信号），中间宿主的任何写入都是未定义行为。

## 先分清三件事

把冲突拆成三个问题，各自的答案都不能单独充当保证：

| 问题 | 本项目对应手段 | 单靠它能否防止在飞读写重叠？ |
|---|---|---|
| 写在哪 | 单表新记录槽、当前帧槽的独立环、或重建前的旧目标 | 决定是否碰同一地址；需要配合回收／等待纪律 |
| CPU 写入何时可供 GPU 读 | HOST_VISIBLE 写入后必要时 flush；经 staging 拷贝时由上传票据让图形队列等待，并在需要处落实内存依赖 | **不能**证明上一次 GPU 读取已经结束 |
| 旧读者何时离开 | 当前帧槽 fence、所有在飞 draw 的 fence、或 `device_wait_idle` | 能确定复用／销毁时机，但不负责非 coherent 内存的 flush |

本项目 `BufferRole::Storage` 需要 `HOST_VISIBLE`；`HOST_COHERENT` 只是偏好。`GpuBuffer::write` 在非 coherent 内存上按 atom 对齐 flush，`read` 相应 invalidate；**fence 管执行完成，flush/invalidate 管内存可见性**。所有帧槽当前为两个（`MAX_FRAMES_IN_FLIGHT = 2`）。

## 方式一：一块固定 GPU 缓冲，变动记录换槽

**对象表的 buffer 只有一份，但表内同一对象的记录可以先旧后新同时存在。** 它不是“一份内存随便原地覆盖”；安全性来自**新记录槽发布＋旧记录槽延迟复用**。对象表上限 131072 条，每条 48 B，总计 6 MiB `DEVICE_LOCAL` 存储；两帧的 set2/b0 都绑定这一块 buffer，描述符不随对象改变。

**Vulkan 形态**：单个 `VkBuffer` + 固定 `VkDescriptorSet`；新旧两版是同一 buffer 的两个 offset，不换绑定、不需要 `vkDeviceWaitIdle`。安全性只依赖“旧 offset 的字节在相关提交 retires 前不被覆盖”。`DEVICE_LOCAL` 内存的写入走 staging buffer + `vkCmdCopyBuffer`。

![同一块对象表内的旧记录槽与新记录槽并存，回收旧槽须等旧绘制结束](../_assets/cpu-gpu-object-versioning.png)

图中的槽 17／42 只是示意编号。对象身份、mesh 内容票据或材质身份改变时，上传链先分配新对象槽，把新槽号登记进槽位登记表，并把旧槽放进待回收列表（代码里叫 graveyard）；随后 48 B 记录进入 staging 批次，由 transfer 复制到对象表，图形提交等待上传票据。登记新槽号不代表 GPU 此时就能读到新记录，真正的读取仍要等上传票据满足。**上传完成只保证新记录可读，不等于旧槽可回收**；旧槽必须再等所有可能读取它的在飞 draw 完成才返还 free list。分配与回收是两条独立流程，不能混成一条。模型矩阵或材质内容的变更不必逐次换对象槽，它们分别走帧槽环；不要误以为每次物体移动都换对象记录。

**适用形状**：记录相对稳定、槽位可留余量、允许新旧版本短暂并存，且要维持固定的大表与描述符身份。代价是暂时多占槽位、每次换槽需要上传并更新登记表，待回收列表排空可能等待在飞 draw。对象表这一做法并非说“CPU/GPU 异步时必须双份完整 buffer”：此处重复的是*个别记录*，不是整张 6 MiB 表。

## 方式二：按在飞帧槽复制物理存储

**同一条逻辑数据对应两个物理 buffer；CPU 只改已等完 fence 的当前槽，上一帧的 GPU 读另一槽。** 这是 `LightTable` 光源环、模型环、材质环等的更新形状。每个帧槽的 descriptor set 指向本槽 buffer；切到下一槽时绑定对应那一套，而不是把同一套描述符改来改去。

**Vulkan 形态**：`N = MAX_FRAMES_IN_FLIGHT`（本项目为 2）个 `VkBuffer`，对应 `N` 套 `VkDescriptorSet`，录制时 `vkCmdBindDescriptorSets` 绑当前帧索引那套。写第 i 槽前 `vkWaitForFences(fence[i])` 等本槽上次 `vkQueueSubmit` 的信号；非 `VK_MEMORY_PROPERTY_HOST_COHERENT` 内存由 `vkFlushMappedMemoryRanges` 补齐，范围按 `nonCoherentAtomSize` 向两端取整。等本槽不必等另一槽。

![两个独立帧槽交替写入，CPU 等本槽完成，另一槽的 GPU 读可继续](../_assets/cpu-gpu-frame-rings.png)

图里的 A／B 对应当前实现的槽 0／1。在 `draw_frame` 里，先 `wait_for_slot` 等**当前槽上次提交**的 fence，再取当前槽索引并写各环；fence 只在真正提交前重置。CPU 写光源等 `HOST_VISIBLE` 存储时，非 coherent 内存由 `GpuBuffer::write` 补 flush。**等当前槽不必等另一槽**：两槽互不覆盖，代价是多一份物理存储。

这种策略的第二个问题是**变更如何传播给每一份**。静止的记录不必每轮都上传，但发生改变时每个槽在下次可安全写入时，都得收到最新值：

- 模型/LOD 变体表的待写项**按槽分别记录**，每槽覆盖后才清除；材质环则每帧按在场唯一材质全量写入。两种工作量不同，却共用“等当前槽再写”的安全前提。
- 光源表每槽 256 × 64 B = 16 KiB，两槽 32 KiB，比单份多 16 KiB；正常交替调用 `LightTable::write_dirty(slot)`，一条脏光源写到两个槽以后稳态零写。

**现役实现边界，不能误读成强保证**：`LightTable::dirty` 记录的是“剩余写次数 = 2”，而不是“已写过哪些槽”。如果同一脏行连续调用两次 `write_dirty(0)`，会重复写槽 0 并清掉记录，槽 1 仍留旧值；正常 `draw_frame` 交替两槽、每轮调用一次时不会触发这条路径，但 `write_dirty` 方法本身未阻止。后续若要重入、手动重置槽位或复用该方法，需按槽位追踪覆盖位；这项是**现状约束／潜在正确性缺口**，不是已经修复的保证。

**适用形状**：数据经常原地变化（例如光的位置或物体变换），又不愿每次更换索引；相对较小的表/环适合用复制空间换常态无等待。这里“每轮都复制一整张表”是误解：光源和模型可只写脏行，材质环才按本项目当前实现全写。

## 方式三：旧使用者全部离开后再改或重建

**先把 GPU 相关在飞工作排空，再原地写、销毁旧资源或创建替代品。** 本项目的典型冷路径是窗口变化后的 swapchain 及尺寸相关资源重建：`Swapchain::rebuild` 在实际尺寸变化时 `device_wait_idle`，之后销毁旧 swapchain 并建新；窗口最小化和尺寸未变时会早退。`driver/host/frame.rs` 的重建链随后也处理 FramePool 深度、G-buffer、cluster、Bloom、SMAA、Hi-Z 等，部分资源重建内部各自再次等待设备空闲。

**Vulkan 形态**：`vkDeviceWaitIdle`（或对所有相关 `VkFence` 精确等待）→ 原地 `vkCmdUpdateBuffer`／映射覆盖，或 `vkDestroyBuffer` + `vkCreateBuffer` + `vkAllocateMemory` + `vkBindBufferMemory` 重建，并重建 `VkDescriptorSet`。

```text
旧 draw / transfer 尚在运行 → device_wait_idle → 旧队列工作完成
                                             → 拆旧资源／重建新资源
                                             → 后续帧重新录制
```

**这不是普通光源/材质逐帧改值的方法**：全设备等待会阻断并行，`swapchain.rs` 的源码注释给单次真重建约 60 ms 的量级（现场估值，不是通用基准）；适合低频结构变化。若只影响某帧槽且能证明它的 fence 已完成，方式二用较小粒度的等待，不必 `device_wait_idle`。也可针对相关提交做精确等待；“等待”是消除竞态的策略，`device_wait_idle` 只是本项目冷路径采取的一个较粗实例。

**WSI 边界不能混同**：`device_wait_idle` 保证队列里的工作完成，**不自动证明呈现引擎已经消费了交换链相关的 `render_finished` 信号量**；不能把本图解释成所有 WSI 对象都可仅凭 idle 安全复用。具体交换链重建和呈现同步另按 `render/core/device/swapchain.rs` 与帧提交路径校验。

## 横向选择：份数和同步位置在哪里

本三分法只描述**宿主写侧**（CPU 往表里写）；GPU 自己写、自己读的表不在此列，见 [Buffer 形态总表](Buffer形态总表.md) 的 II 类枚举。

| 维度 | 单表＋换记录槽 | 每帧槽一份 | 等待后原地修改／重建 |
|---|---|---|---|
| 物理布局 | 一块固定 buffer；新旧记录槽暂时并存 | 两份 buffer（本项目）；各有对应的帧槽描述符 | 一份当前资源；修改／替换前先让相关旧使用完成 |
| 旧 GPU 读能否与 CPU 准备新数据并行 | 能，旧槽保留，新槽走上传 | 能，另一槽仍可被读 | 准备可并行，但修改／拆旧要等到安全点 |
| 常态开销 | 单表容量＋少量过渡槽、上传票据与延迟回收 | 每份的存储空间、按槽传播变更 | 阻塞在安全点；冷路径可接受 |
| 本项目例子 | InstanceTables 对象表，MeshPool 的回收记录同类但粒度不同 | LightTable、模型环、材质环 | swapchain 与相关尺寸资源重建 |
| 关键防线 | 不在旧读完成前复用旧记录槽 | 当前槽 fence 完成，所有槽最终得到最新值 | 等待范围覆盖所有相关在飞使用，拆除顺序另核对 |

**同一个系统里三种能并存。** SCGI 表面缓存的 `surface_cache.rs` 一处就齐了（结构见 [02-Volume与cell格子系统](../SCGI/02-Volume与cell格子系统.md) 的「GPU 内的结构形态」一节）——`cell_patch` 与 patch 各表是单份 `VkBuffer`（单份但由 GPU 自管换槽 II-2，不是方式一；靠 `scrolling.wgsl`/`defrag.wgsl` 换槽，详见 [Buffer 形态总表](Buffer形态总表.md)）；`ubos`、`counters`、`gi_lights` 是长度为 2 的 `Vec<GpuBuffer>`（方式二）；改 `size/res/cascades/capacity` 时 `device_wait_idle` 后整组重建（方式三，`remote/features/gi.rs`）。所以“一个类型对应一种策略”不成立，必须逐个 binding 看。

**内存属性、写入媒介、WAR 防护是三个互不推导的维度。** 内存属性（是否 `VK_MEMORY_PROPERTY_HOST_VISIBLE`）决定 CPU 能否映射直写；写入媒介决定字节怎么上 GPU（下面一段详述）；WAR 防护（`VkFence`、槽引用计数、`vkDeviceWaitIdle`）决定旧读是否结束。常见错配是“以为把 buffer 改成 HOST_VISIBLE 就等于解决了竞态”。

**写入媒介不是第四种竞态策略。** `vkCmdUpdateBuffer`、staging＋`vkCmdCopyBuffer`、映射 HOST_VISIBLE 内存，回答的是“怎样把新字节放上 GPU”，不自动回答“旧 GPU 读完没有”。单份 buffer 也可经 staging 更新，但在**相同地址原地覆盖**前必须保证旧读完成或建立合法顺序；光加“写完后供后续 shader 读”的屏障挡不住之前仍在读的提交。因此“想把光源表改成独一份，只能 `vkCmdUpdateBuffer`”不成立，`vkCmdUpdateBuffer` 只是可选媒介，且本项目光源表当前并未使用它。

## 定位一份 buffer：先看三处，再自问四句

同一个 `GpuBuffer` 类型装着不同更新策略的表，靠三处代码位置分辨：

1. **声明类型**：字段是 `GpuBuffer` 还是 `Vec<GpuBuffer>`——后者是每帧槽（方式二），长度等于 `MAX_FRAMES_IN_FLIGHT`。
2. **描述符绑定**：`build_sets` 里绑 `self.X.buffer()` 还是 `self.X[frame].buffer()`。这是最硬的证据——两张 per-frame `VkDescriptorSet` 里，带 `[frame]` 的每帧换份，其余两帧共用一份。
3. **写入调用点**：全库 grep `.write(`。只在构造时写一次 = 之后归 GPU；每帧写 = 宿主驱动；只在重建路径写 = 方式三。

定位到之后，再自问四句确认安全性：

1. 谁拥有实际 buffer/image？索引/描述符是指向一个固定对象还是随槽变化？
2. 新数据写在哪个地址；那片字节可能正被哪个在飞命令读取？
3. 哪个 fence、上传票据或队列空闲点分别证明“旧读者已走”和“新数据已到”？不要把两件事混为一谈。
4. 旧记录/旧资源何时允许复用或销毁；如果有多份物理存储，哪些份已经同步到最新版本？

## 源码与关联阅读

文中的“布局”指物理存储份数、记录版本与时间上的所有权安排，不是 Vulkan 的 `VkDescriptorSetLayout`、结构体字节对齐或显存类型分区。以下源码判断依据 2026-10-27 当前检出的 `ash_renderer`。

- [地基：光源表为什么两份](../../阅读路线/地基.md#八光源表为什么两份)：最初提出三种做法的阅读笔记。
- `ash_renderer/src/render/resident/tables/instance_table.rs`：对象表单 buffer、每槽描述符与旧槽 graveyard；`ash_renderer/src/driver/upload.rs`：换槽、staging 上传与回收节拍；`ash_renderer/src/render/core/device/transfer/mod.rs`：上传服务与票据。
- `ash_renderer/src/render/resident/tables/light_table.rs`：光源双份环与脏行写次数；`ash_renderer/src/scene/mechanism/assets/ledger.rs`：模型/LOD 各槽待写记录；`ash_renderer/src/driver/host/drawlist.rs`：材质环全写。
- `ash_renderer/src/driver/host/frame.rs`、`ash_renderer/src/render/frame/frame_pool.rs` 与 `ash_renderer/src/render/frame/record.rs`：当前帧槽等待、写环与提交；`ash_renderer/src/render/core/device/memory/`：`role.rs` 的 HOST_VISIBLE 与 coherent 偏好，`buffer.rs` 的非 coherent flush/invalidate。
- `ash_renderer/src/render/core/device/swapchain.rs`：冷路径排空、重建与 WSI 边界。以上只描述代码现状，不以文字代替 Vulkan 验证层及运行测试。
- 三种策略在同一结构体里并存的实例：`ash_renderer/src/render/resident/tables/surface_cache.rs`（`cell_patch` 单份、`ubos`/`counters` 为 `Vec<GpuBuffer>`、规格变更走重建）+ [02-Volume与cell格子系统](../SCGI/02-Volume与cell格子系统.md) 的「GPU 内的结构形态」一节。
