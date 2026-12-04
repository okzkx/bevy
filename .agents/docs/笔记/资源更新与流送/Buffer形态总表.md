# Buffer 形态总表：物理份数与访问形态

**结论先行**：本项目里一块“表”落在两种正交维度上——**物理份数**（内存里有几份 `VkBuffer`）和**访问形态**（谁写、靠什么防覆盖）。两者互不推导：同样是单份，可以是宿主换槽写、GPU 原子领槽、GPU 槽生命周期、GPU 纪元标签或 GPU 每帧重写；同样是多份，可以是帧槽环（`FrameRings`，按 `frame % N` 当前槽）或帧奇偶乒乓（`FrameParity`，按 `frame & 1` 写一份读另一份）。本文把当前工程的全部实例逐一定位，作为改名与型别收束的依据。

本文是快照，不是类型系统闭合：枚举只覆盖**当前**这 11 个 `ResidentBuffer` 实例与 2 种多份结构，将来新增形态需要回到本文补一行，不能假设“没列到的写法就不合法”。

## 两个互不推导的维度

| 维度 | 取值 | 谁来决定 |
|---|---|---|
| 物理份数 | 单份 `GpuBuffer` / `ResidentBuffer`；N 份帧槽 `FrameRings`；2 份乒乓 `FrameParity` | 内存里实际有几块 `VkBuffer`，以及描述符按什么取份 |
| 访问形态 | `ResidentUsage` 5 种（仅单份）；乒乓例外由 `FrameParity` 表达 | 运行期由谁写、覆盖如何被排除（协议在 shader 里） |

单份的两个包装：

- `GpuBuffer`：一块 `VkBuffer` + 内存 + `write`/`read`，不标形态。
- `ResidentBuffer = GpuBuffer + ResidentUsage`：只标注“单份”与访问形态；构造初值走 `write_init`，回读走 `read`，**不提供运行期任意写口**。它仍是单份，不表达多份语义。

多份的两种结构（都**不属于** `ResidentBuffer`）：

- `FrameRings`：`N = MAX_FRAMES_IN_FLIGHT`（本项目 2）份，录制时按 `frame % N` 绑当前槽，读的是“当前帧这一槽”。
- `FrameParity`：固定 2 份，GPU 按 `frame & 1` 写其中一份、读**另一份（上一帧写的那份）**。物理份数恰好也是 2 只是巧合，语义按奇偶、不按帧槽。

`HostRead` trait 把 `GpuBuffer` 与 `ResidentBuffer` 的回读统一成一个方法，BRP 读数族（`remote/common/readback.rs`）不关心具体类型。

## 单份访问形态总表

前 5 种进 `ResidentUsage`，第 6 种（II-4）由 `FrameParity` 表达，故不在枚举内。

| 编号 | 形态 | 谁写 | 防覆盖手段 | 实例 |
|---|---|---|---|---|
| I-1 | 宿主换槽 + 延迟回收 | 宿主（经上传批次） | 新槽先发布，旧槽进 graveyard 等全部在飞 draw 的 fence 后才复用 | `object_buffer`（`instance_table.rs`） |
| II-1 | GPU 原子环形游标 | GPU | shader `atomicAdd` 领槽，宿主运行期不写 | `ring`（`surface_cache.rs`） |
| II-2 | GPU 槽生命周期 | GPU | 抢槽 / defrag 搬移 / scrolling 释放，正反查指针维护归属 | `cell_patch`、`patch_cell`、`patch_geometry`、`patch_statistics` |
| II-3 | GPU 纪元标签 | GPU | 用帧号当标签仲裁，免逐帧清零 | `cell_marks` |
| II-4 | GPU 帧奇偶 ping-pong | GPU | `frame.x & 1` 写一份、读另一份（物理两份，`FrameParity`） | `patch_irradiance` |
| II-5 | GPU 每帧固定重写 | GPU | 固定角色全量覆盖（可自读上一帧历史） | `filtered_irradiance0`、`filtered_irradiance1` |

要点：

- **只有 I-1 由宿主在运行期写**。其余五种的宿主只写建表初值、之后只做回读；`ResidentUsage::is_host_written()` 仅对 `HostSlotSwap` 为真。`object_buffer` 还是 `DEVICE_LOCAL`（`BufferRole::DeviceStorage`），宿主运行期改写其实走 staging 传输，**从不调用 `.write()`**；SCGI 那 10 个是 `HOST_VISIBLE`（`BufferRole::Storage`），也只在构造时写一次。因此当前**没有任何运行期宿主 `.write()` 调用**——形态级的写方法门控会是死代码，不加。
- **形态是声明，不是运行期分支**。同一形态的 CPU 侧操作相同（构造初值 + 回读），差别全在 shader 的写协议里；CPU 侧既然测不到 GPU 协议，就不做运行期判别。
- `DerefMut` 已从 `ResidentBuffer` 删除，运行期写口只剩 `write_init`（建表初值）与 `read`（回读），避免绕过形态直接写。

## 与三种存储更新策略的关系

[CPU 与 GPU 异步访问：三种存储与更新策略](CPU与GPU异步访问：三种存储与更新策略.md) 的“方式一 / 二 / 三”只描述**宿主写侧**：对象表换槽（方式一）、`FrameRings` 帧槽环（方式二）、`swapchain` 重建（方式三）。它不覆盖 GPU 写 GPU 读的表——SCGI 的 10 个 `ResidentBuffer` 属这一侧，落在本文的 II 类枚举里。

因此不把 `cell_patch` 与 patch 各表再标成“方式一”：它们是**单份但由 GPU 自管换槽（II-2）**，宿主运行期不写，靠 shader 的抢槽/defrag/scrolling 协议而不是“新记录槽发布＋旧槽延迟回收”来防覆盖。三者是“保留、收窄口径”，不是“过时作废”。

## 源码位置

- 枚举与判定：`ash_renderer/src/render/core/device/memory/resident_usage.rs`（`ResidentUsage`，5 种）、`resident_buffer.rs`（`ResidentBuffer`）、`host_read.rs`（`HostRead`）。
- 多份结构：`ash_renderer/src/render/core/device/memory/frame_rings.rs`（`FrameRings`）、`frame_parity.rs`（`FrameParity`）。
- 单份实例的绑定与用法：`ash_renderer/src/render/resident/tables/surface_cache.rs`（`gi` 集 b0–b15）、`instance_table.rs`（`object_buffer`）。
- 帧奇偶的 shader 协议：`estimation.wgsl`（`frame.x & 1` 选份）、`spatial_filter.wgsl`、`defrag.wgsl`、`patch_alloc.wgsl`、`bounce_alloc.wgsl`。
