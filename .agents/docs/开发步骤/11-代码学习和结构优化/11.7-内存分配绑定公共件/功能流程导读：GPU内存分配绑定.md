# 功能流程导读：GPU 内存分配绑定

这篇导读讲清楚在 `ash_renderer` 里，一张 Vulkan 图像（image）或一块缓冲（buffer）在创建出逻辑句柄之后，是怎么一步步选出合适的显存类型、完成分配并绑定成可用资源的。

**核心判断：11.7 把原本分散在 7 处的重复显存分配代码收拢成了唯一公共入口 `create_bound_image_memory` 和 `create_bound_buffer_memory`——由公共件统一完成「选内存类型 → 分配显存 → 绑定句柄，绑定失败立即释放」，调用方拿到 `BoundMemory` 后只需专注建视图、做内存映射或加入资源表。**

改造前，这 7 处调用点各自手写了一遍几乎一样的分配和绑定逻辑，其中 IBL 环境贴图（`environment.rs`）在绑定失败时甚至漏掉了显存释放；改造后，7 处全部简化为一行公共调用，并一次性补齐了失败回滚。

> **演进提示**：本文记录 11.7 抽象公共件时的代码分布。后续步骤 12/13 对功能目录分层后，IBL、GI、SSAO 和可见性模块的贴图文件移入了各自的 `resources/` 子目录（下表已一并标注现行路径），而底层的 `bound_memory.rs`、`memory_contract.rs`、`gpu_buffer.rs`、`gpu_image.rs` 和 `attachment.rs` 路径完全保持不变。

## 一、涉及的文件与职责分工

| 11.7 时期路径 | 现行代码路径（若已迁移） | 一句话职责 |
| --- | --- | --- |
| `render/core/device/buffer/allocation/bound_memory.rs` | 保持不变 | 定义 `BoundMemory`（显存句柄、类型下标、字节大小、对齐）和两个构造函数，是全项目唯一的分配与绑定入口 |
| `render/core/device/buffer/allocation/memory_contract.rs` | 保持不变 | `MemoryContract` 记录显卡全部显存类型表、属性标志、堆容量与非一致显存对齐，`find_type` 负责按条件挑选显存类型 |
| `render/core/device/buffer/allocation/gpu_buffer.rs` | 保持不变 | `GpuBuffer` 调用缓冲分配入口拿显存，随后自行决定是否映射（map）和刷新（flush），销毁时负责解除映射并释放 |
| `render/resident/assets/gpu_image.rs` | 保持不变 | `GpuImage` 调用图像分配入口拿显存，随后建立图像视图（view）；按 `view → image → memory` 顺序销毁 |
| `render/core/target/attachment.rs` | 保持不变 | `bind_and_view` 负责离屏渲染附件的图像 + 显存 + 视图三件套；`Attachment` 是纯数据，销毁交给 `ColorTarget` / `DepthTarget` |
| `render/passes/ibl/environment.rs` | `render/passes/ibl/resources/targets.rs` | 创建 IBL 环境贴图；本段顺手修复了原本 `bind` 失败漏释放显存的隐患 |
| `render/passes/gi/screen_gather.rs`、`ssao/ssao_targets.rs`、`visibility/hiz.rs` | 现位于各自目录的 `resources/{targets,targets,hiz_pyramid}.rs` | 三个渲染功能各自的离屏贴图目标，只保留一行公共调用及失败时销毁图像句柄 |
| `render/core/device/one_shot_readback.rs` | 保持不变 | 一次性回读用的中转缓冲（staging buffer），**明确豁免**公共件：分配、绑定与映射仍在 `new` 里手写，失败由自身的 `Drop` 兜底 |

## 二、公共件与调用方各自持有什么

把边界划清，就不会出现重复释放或漏释放：

- **公共件返回的 `BoundMemory`**：只包含 `{ memory, memory_type, size, alignment }` 四个纯数据字段，告诉你“分到了哪块显存、属于哪类内存、占了多大、对齐是多少”。它不持有 image 或 buffer 句柄，也没有实现 `Drop`，拿到后所有权立即交回调用方。
- **各个调用方**：`GpuImage`、`Attachment`、`IblImage`、`SsaoImage`、`ScgiTargets` 各自保存图像句柄和 `bound.memory`，销毁时沿用各自既有的析构顺序；`GpuBuffer` 则额外记录映射后的 CPU 指针 `mapped`、内存属性标志 `property_flags` 和非一致显存对齐粒度 `non_coherent_atom_size`。
- **`MemoryContract`**：在设备初始化时一次性查询显卡硬件信息生成。只要申请的显存属性在当前显卡上找不到匹配项，`find_type` 就会直接报错返回，不会分配任何显存。

## 三、图像（Image）显存分配的一步步走读

1. **先建逻辑句柄**：调用方先通过 `device.create_image(...)` 创建 Vulkan 图像对象（此时还没有真正占用显存）。
2. **选类型、分配并绑定**：调用 `create_bound_image_memory(device, contract, image)`，内部依次完成 4 步：
   - 调用 `get_image_memory_requirements` 查询这张图需要多少字节（`size`）、对齐要求（`alignment`）以及允许使用的显存类型掩码（`memory_type_bits`）。
   - 调用 `contract.find_type(bits, DEVICE_LOCAL, empty)`，选出显卡高速本地显存（`DEVICE_LOCAL`）类型。
   - 调用 `allocate_memory` 按实际所需字节数和选出的类型下标申请显存。
   - 调用 `bind_image_memory` 把显存绑到图像句柄上。**如果绑定失败，公共件内部立刻调用 `free_memory` 回收刚分出的显存**，再返回 `Err`。
3. **建立视图与记账**：回到调用方后，`gpu_image`、`attachment` 和三个渲染 pass 继续创建图像视图（`VkImageView`，告诉着色器如何读取这张图）；IBL 直接组装 `IblImage { device, image, memory }`；`gpu_image` 还会记录 `alloc_bytes` 供显存统计使用。
4. **后续步骤失败时回滚**：如果在第 3 步创建视图失败，调用方按各自既定顺序先 `free_memory(bound.memory)` 再 `destroy_image`。因为公共件自己不留残局，整条创建链路不会产生显存泄漏。
5. **稳态运行**：创建好的资源挂在 `ResidentAssets` 或对应功能模块的结构体中，直到窗口重建或程序退出时由各自的 `Drop` 释放。

## 四、缓冲（Buffer）显存分配的一步步走读

1. **先建缓冲句柄**：调用 `device.create_buffer(usage, size)` 创建逻辑缓冲对象。
2. **按角色选型、分配并绑定**：调用 `create_bound_buffer_memory(device, contract, role, buffer)`：
   - 先通过 `role.spec()` 取出这种缓冲角色的必选和首选显存属性（例如 CPU 上传用的 staging 角色要求 `HOST_VISIBLE`，让 CPU 可以直接写）。
   - 调用 `contract.find_type` 挑出最匹配的显存类型。
   - 如果缓冲用途包含 `SHADER_DEVICE_ADDRESS`（简称 BDA，着色器设备地址，允许光追等着色器通过 64 位地址直接访问显存），就给分配请求挂上 `VkMemoryAllocateFlagsInfo { DEVICE_ADDRESS }` 标志。
   - 调用 `allocate_memory` 分配显存，再 `bind_buffer_memory` 绑定；若绑定失败，同样立即 `free_memory` 后返回错误。
3. **按需映射给 CPU**：回到 `GpuBuffer::create_inner`，如果显存具备 `HOST_VISIBLE` 属性，就调用 `map_memory` 把它映射到 CPU 地址空间（映射失败时立刻释放显存），并保存 `mapped` 指针与 `non_coherent_atom_size`，后续每次 `write` 会据此决定是否需要手动 flush 刷新缓存。
4. **稳态与销毁**：`GpuBuffer::Drop` 负责按顺序解除映射（若已映射）、释放显存、销毁缓冲句柄。

## 五、每一种失败路径是怎么兜底的

- **选型失败（`find_type` 报错）**：此时还没向驱动申请显存，直接返回错误，无泄漏。
- **分配失败（`allocate_memory` 报错）**：底层 `vk::Result` 通过 `VulkanError::Vk(#[from] vk::Result)` 自动转成错误返回，无泄漏。
- **绑定失败（`bind_*_memory` 报错）**：公共件内部立刻 `free_memory` 回收显存再返回错误；外层调用方通过 `.inspect_err` 销毁逻辑句柄（`destroy_image` 或 `destroy_buffer`）。
- **CPU 映射失败（仅缓冲）**：`GpuBuffer` 侧收到错误后释放刚拿到的 `bound.memory` 并销毁缓冲句柄再返回。
- **成功稳态**：每块成功分配出来的 `memory` 始终只有一个明确的所有者，释放时机与改造前完全一致。

## 六、11.7 代码改动汇总

- **新增 `bound_memory.rs`（101 行）**：实现 `BoundMemory` 与两个 `create_bound_*` 构造函数。函数文档里明确写了「失败时已回收显存」，且故意只接收 `device` 和 `contract` 两个参数而不接收整个 `&Context`，因为底层资源创建只需要这两样东西，依赖更轻。
- **更新 `allocation/mod.rs` 与 `buffer/mod.rs`**：注册 `bound_memory` 模块并做两层平铺重导出，外部统一通过 `buffer::{create_bound_image_memory, ...}` 调用。
- **删除三份重复的 `create_bound_memory` 副本**：`screen_gather`、`ssao_targets` 和 `hiz` 各删掉 20～30 行重复实现，统一替换为 `create_bound_image_memory(...).inspect_err(...)`；`screen_gather` 还顺手清掉了不再使用的 `VulkanError` 导入。
- **精简 `attachment.rs`**：把 `bind_and_view` 里原本的内联分配块换成一行公共调用，`Attachment` 字段改从 `bound.*` 取值，视图创建失败的释放逻辑保持不变。
- **修复 `environment.rs`**：把原本容易漏释放的 `memory_type.and_then` 链替换成 `create_bound_image_memory(...).map(IblImage)`，绑定失败漏 free 的隐患由公共件彻底消除。
- **精简 `gpu_image.rs` 与 `gpu_buffer.rs`**：去掉重复的四段内联分配代码，日志字段改为读取 `bound.*`；`GpuBuffer` 把 BDA 标志判断顺手移入公共件，条件与行为完全不变，原有 `impl Drop` 一行未动。
- **保留 `one_shot_readback.rs`**：作为一次性中转缓冲明确豁免，保持原有手写实现。
