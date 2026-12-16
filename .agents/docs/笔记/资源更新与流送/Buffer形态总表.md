# Buffer 形态总表：物理份数与访问形态

在 `ash_renderer` 里，同样是用 `GpuBuffer` 包装的一块显存缓冲，背后的用法却大不相同：有的全工程只有一份，有的按并发帧数建了两份，有的则是奇偶两份轮流写一份、读另一份；而且哪怕同样是“只有一份”，防止读写撞车的规则也完全不同。

如果不把“内存里实际有几份 `VkBuffer`”和“运行期谁来写、靠什么防覆盖”拆开看，很容易把性质完全不同的表混为一谈，甚至误以为所有单份缓冲都能在 CPU 侧随意调用 `.write()`。下面把当前工程里的全部常驻表与多份缓冲逐一定位，方便阅读代码和后续新增缓冲时直接对照。

**一块显存缓冲的形态由两个互不推导的维度共同决定：物理上有几份 `VkBuffer`，以及运行期由谁写入、靠什么防止覆盖。**

## 1. 两个互不推导的维度：物理份数与访问形态

![显存缓冲三种物理形态与防覆盖策略](../_assets/buffer-forms-matrix.png)

先把这两个维度彻底分开：

| 维度 | 工程里的取值 | 决定什么 |
|---|---|---|
| 物理份数 | 单份 `GpuBuffer` / `ResidentBuffer`；N 份帧槽轮转 `FrameRings`；固定 2 份奇偶乒乓 `FrameParity` | 显存里实际建了几块 `VkBuffer`，以及描述符绑定时按什么规则选份 |
| 访问形态 | `ResidentUsage` 5 种（仅用于单份）；奇偶乒乓由 `FrameParity` 类型直接表达 | 运行期谁来写、靠什么排除读写覆盖（具体规则写在 shader 或上传链里） |

### 单份缓冲的两种包装

- **`GpuBuffer`**：最底层的封装，对应一块 `VkBuffer` 加一块绑定的显存，提供 `write` 和 `read` 接口，不声明访问形态。
- **`ResidentBuffer`**：在 `GpuBuffer` 外面包了一层壳，构造时必须传入 `ResidentUsage` 声明它的运行期写协议。它只开放只读借用（`Deref<Target = GpuBuffer>`）和诊断回读口 `read`，**故意删掉了 `DerefMut`，也不提供运行期 CPU 写接口**，防止调用方绕开协议直接覆写正在被 GPU 读取的单份表。

### 多份缓冲的两种结构（均不属于 `ResidentBuffer`）

- **`FrameRings`**：物理上建 `N = MAX_FRAMES_IN_FLIGHT`（本工程为 2）份。录制命令时按 `frame % N` 绑定当前帧槽，这一帧读写的都是“当前帧自己那一份”。
- **`FrameParity`**：物理上固定建 2 份，GPU 按 `frame & 1`（帧号奇偶）写其中一份、同时读**另一份（上一帧写完的那份）**。它和 `FrameRings` 物理上恰好都是 2 份只是巧合，语义上是前后两帧交替乒乓，不会随着并发帧数改变。

此外，`HostRead` trait 把 `GpuBuffer` 和 `ResidentBuffer` 的主机侧回读统一成一个方法，供 `render/core/port_error.rs` 里的诊断读取工具复用，调用方不用关心底层是哪一种包装。

## 2. 单份常驻表与奇偶乒乓的完整清单

目前工程里一共有 **13 个 `ResidentBuffer` 实例**（对象表 1 个 + SCGI 表面缓存 12 个）和 **1 个 `FrameParity` 实例**（`patch_irradiance`）。前 5 种单份形态收在 `ResidentUsage` 枚举里，第 6 种奇偶乒乓直接由 `FrameParity` 类型表达：

| 编号 | 形态 | 对应枚举 / 类型 | 谁写 | 靠什么防覆盖 | 当前工程实例 |
|---|---|---|---|---|---|
| I-1 | 宿主换槽 + 延迟回收 | `ResidentUsage::HostSlotSwap` | CPU（经上传批次拷贝） | 新槽写完再发布，旧槽进延迟回收队列，等全部未完成绘制的 fence 结束后才复用 | `object_buffer`（`instance_table.rs`） |
| II-1 | GPU 原子环形游标 | `ResidentUsage::GpuRingCursor` | GPU compute | shader 用 `atomicAdd` 领取连续槽位或累加间接参数，CPU 运行期不写 | `ring`、`dispatch_args`（`passes/gi/resources/table.rs`） |
| II-2 | GPU 自管槽位生命周期 | `ResidentUsage::GpuSlotLifecycle` | GPU compute | 由 shader 自己做抢槽、碎片整理搬移和滚动释放，靠正反查索引维护归属 | `cell_patch`、`patch_cell`、`patch_geometry`、`patch_statistics` |
| II-3 | GPU 纪元标签 | `ResidentUsage::GpuEpochTag` | GPU compute | 把当前帧号当时间戳标签做判断，免去每帧整表清零 | `cell_marks` |
| II-4 | GPU 帧奇偶乒乓 | `FrameParity`（物理 2 份） | GPU compute | `frame.x & 1` 写其中一份、读上一帧写好的另一份 | `patch_irradiance` |
| II-5 | GPU 每帧固定重写 | `ResidentUsage::GpuFrameRewrite` | GPU compute | 每帧按固定角色全量覆写（部分表可先自读上一帧历史再覆盖） | `filtered_irradiance0`、`filtered_irradiance1`、`emissive_triangles`、`emissive_chunks`、`active_patches` |

理解这张清单时，有三个关键事实需要记住：

- **这 13 个 `ResidentBuffer` 和 1 个 `FrameParity` 全部位于 `DEVICE_LOCAL` 纯显存**：对象表（I-1）和 11 个 GI 表用的是 `BufferRole::DeviceStorage`，`dispatch_args` 用的是 `BufferRole::ShadowCounts`。它们在建表时通过一次性 GPU `vkCmdFillBuffer`（`fill_device_buffer_ranges`）清零或填入哨兵值，对象表运行期更新也只走 `staging` 传输拷贝。CPU 侧从始至终都不会调用 `.write()`，所以 `ResidentBuffer` 干脆连写方法都不提供。
- **`ResidentUsage` 是写给开发者的协议声明，不是运行期分支**：这些单份表在 CPU 侧的操作完全一样（建表 + 按需诊断回读），真正的差异全在 shader 的读写协议里。既然 CPU 侧测不到 shader 里的并发协议，就没有必要在运行期对 `ResidentUsage` 做 `match` 分支判断。
- **清单是当前工程的事实盘点，不是封闭集合**：今后如果引入新的单份 GPU 访问模式，只需给 `ResidentUsage` 补一个变体并同步更新本表即可。

## 3. 与“三种存储与更新策略”的分工

[CPU 与 GPU 异步访问：三种存储与更新策略](CPU与GPU异步访问：三种存储与更新策略.md) 里的“方式一 / 方式二 / 方式三”，讨论的都是 **CPU 写入侧** 的防冲突手段：

- 方式一：单份大表换槽写（对应本表的 I-1 对象表）；
- 方式二：按并发帧槽复制多份（对应 `FrameRings`，例如模型环、材质环、光源表、每帧 UBO）；
- 方式三：等 GPU 全部干完活再重建（例如窗口缩放时重建交换链和屏幕附件）。

它并不涵盖“GPU 自己写、GPU 自己读”的缓冲。SCGI 表面缓存里的这 12 个单份表和 1 个奇偶乒乓表，全部落在本文的 II 类里。因此不要把 `cell_patch` 或 `patch_geometry` 归类成“方式一”——它们虽然物理上也是单份 `VkBuffer`，但换槽和回收全靠 shader 里的滚动释放与碎片整理（II-2），和 CPU 换槽加延迟回收完全不是一回事。两篇合起来看，才覆盖了全工程的缓冲更新形态。

## 来源

- 枚举与单份包装：`ash_renderer/src/render/core/device/buffer/form/resident_usage.rs`、`resident_buffer.rs`、`render/core/device/buffer/host_read.rs`、`render/core/port_error.rs`
- 多份结构：`ash_renderer/src/render/core/device/buffer/form/frame_rings.rs`、`frame_parity.rs`
- 工程实例：`ash_renderer/src/render/passes/gi/resources/table.rs`（`gi` 描述符集 b0–b19）、`ash_renderer/src/render/resident/tables/instance_table.rs`（`object_buffer`）
- 奇偶乒乓 shader 协议：`ash_renderer/shaders/scene/gi/`（`estimation.wgsl`、`spatial_filter.wgsl`、`defrag.wgsl`、`patch_alloc.wgsl`、`bounce_alloc.wgsl`）
- 姊妹篇：[CPU 与 GPU 异步访问：三种存储与更新策略](CPU与GPU异步访问：三种存储与更新策略.md)、[工程显存分配总表](../显存与资源/工程内存落位总表.md)
