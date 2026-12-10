# 功能流程导读：GPU 内存分配绑定

本篇写「一个 image / buffer 怎样从创建走到拿到可用的显存」的完整路径，面向下一个读代码的人。验收口径在 11.7.1～11.7.4，本篇不复述验收。

## 一句话

资源创建现在只有一条分配入口：**创建 image / buffer 句柄 → `create_bound_image_memory` 或 `create_bound_buffer_memory`（选内存类型 → 分配 → 绑定，失败即回收）→ 调用方拿 `BoundMemory` 建 view / map / 入表**。段前是「7 处各写一遍、environment 绑定失败还漏 free」，段后是「一份公共件 + 7 个只剩一行调用的调用点」。

## 文件分工（一层一句）

| 文件 | 一句话职责 |
|---|---|
| `render/core/device/buffer/allocation/bound_memory.rs` | `BoundMemory`（memory / memory_type / size / alignment）+ 两个构造函数；唯一的分配×绑定入口，失败回收也在里面 |
| `render/core/device/buffer/allocation/memory_contract.rs` | `MemoryContract`：`find_type`（按 bits + required/preferred 选类型）、堆信息、非一致原子对齐 |
| `render/core/device/buffer/allocation/gpu_buffer.rs` | `GpuBuffer`：调 buffer 变体拿内存，再自己 map / 记 flush 策略、Drop 时 unmap + free |
| `render/resident/assets/gpu_image.rs` | `GpuImage`：调 image 变体拿内存，再建 view；Drop 顺序 view → image → memory |
| `render/core/target/attachment.rs` | `bind_and_view`：离屏附件的 image + memory + view 三件套；`Attachment` 纯数据，Drop 在 ColorTarget/DepthTarget |
| `render/passes/ibl/environment.rs` | `create_image`：IBL 的 image；本轮修掉 bind 失败漏 free |
| `render/passes/gi/screen_gather.rs`、`ssao/ssao_targets.rs`、`visibility/hiz.rs` | 三个 pass 自己的离屏目标 image；只留调用 + 失败时 destroy_image |
| `render/core/device/one_shot_readback.rs` | 回读 staging buffer；**豁免**公共件，分配/绑定/映射仍在 `new` 里自己写，失败由 `impl Drop` 兜底 |

## 各级账面（谁收了什么）

- **公共件**：`BoundMemory { memory, memory_type, size, alignment }`——只报「这块显存是谁、哪类、多大、对齐多少」，不持有 image/buffer，也无 `Drop`。
- **调用方**：`GpuImage` / `Attachment` / `IblImage` / `SsaoImage` / `ScgiTargets` 自己的 image 句柄 + `bound.memory`，按各自现有顺序销毁；`GpuBuffer` 额外持有 `mapped` 指针、`property_flags`、`non_coherent_atom_size`。
- **`MemoryContract`**：内存类型表、属性位、堆索引与大小；类型选错会在这里被 `find_type` 拒绝（返回不会分配任何东西）。

## 逐时刻走读（image）

1. **建句柄**：调用方 `create_image(...)`（或 `GpuBuffer::new` 建 buffer）。
2. **选型分配绑定**：`create_bound_image_memory(device, contract, image)`：
   - `get_image_memory_requirements` 拿 `size` / `alignment` / `memory_type_bits`；
   - `contract.find_type(bits, DEVICE_LOCAL, empty)` 选类型；
   - `allocate_memory`（恰量、`memory_type_index`）；
   - `bind_image_memory`，**失败则 `free_memory` 后返回 Err**。
3. **建 view / 记账**：`gpu_image` / `attachment` / 三个 pass 建 view；`environment` 只存 `IblImage { device, image, memory }`；`gpu_image` 再写 `alloc_bytes`。
4. **失败回滚**：若第 3 步 view 失败，`free_memory(bound.memory)` 后 `destroy_image`（各调用点原有顺序）；公共件本身不会留下半分配。
5. **稳态**：资源挂在 `ResidentAssets` / pass 自己的结构体上，直到各自的 `Drop` 或显式重建。

## 逐时刻走读（buffer）

1. **建句柄**：`device.create_buffer(usage, size)`。
2. **选型分配绑定**：`create_bound_buffer_memory(device, contract, role, buffer)`：
   - `role.spec()` 给 required/preferred 属性（例如 HOST_VISIBLE 的 staging 角色）；
   - `contract.find_type` 选类型；
   - `usage.contains(SHADER_DEVICE_ADDRESS)` 时链 `VkMemoryAllocateFlagsInfo { DEVICE_ADDRESS }`；
   - `allocate_memory` → `bind_buffer_memory`（失败 free）。
3. **map**：回到 `GpuBuffer::create_inner`，HOST_VISIBLE 时 `map_memory`（失败 free），记 `mapped` 与 `non_coherent_atom_size`；后续 `write` 走 flush 策略。
4. **稳态**：`GpuBuffer::Drop` 先 unmap（若已映射）再 free memory、销毁 buffer。

## 失败与稳态路径

- 选型失败（`find_type` Err）：尚未分配，直接返回，无泄漏。
- 分配失败：`vk::Result` 经 `VulkanError::Vk(#[from] vk::Result)` 自动转 `Err`，无泄漏。
- 绑定失败：公共件内 `free_memory` 后返回 Err；image 句柄由调用方 `destroy_image`，buffer 句柄由调用方 `destroy_buffer`。
- map 失败（仅 buffer）：`GpuBuffer` 侧 free 后返回 Err。
- 稳态：所有成功路径的 `memory` 都只被一个持有者拥有，释放点与段前一致（`Drop` 或失败分支）。

## 代码改动简要解析（按文件）

- **`bound_memory.rs`（新，101 行）**：`BoundMemory` + 两个 `create_bound_*`；`# Errors` 文档写明「失败时已回收」，并解释为什么按 `device` + `contract` 取参而不是 `&Context`（资源层只有这两样）。
- **`allocation/mod.rs` / `buffer/mod.rs`**：`mod bound_memory;` 与两层平铺再导出，外部统一 `buffer::{create_bound_image_memory, ...}`。
- **三份 `create_bound_memory` 副本删除**：`screen_gather` / `ssao_targets` / `hiz` 各删 20～30 行，改成 `create_bound_image_memory(...).inspect_err destroy_image?`；`screen_gather` 顺带删掉不再使用的 `VulkanError` 导入。
- **`attachment.rs`**：`bind_and_view` 内联块换一行调用，`Attachment` 字段改取 `bound.*`；view 失败仍 free。
- **`environment.rs`**：`memory_type.and_then` 链换成 `create_bound_image_memory(...).map(IblImage)`——原本 bind 失败漏 free 的那条路，现在在公共件里回收。
- **`gpu_image.rs`**：`create_inner` 去掉四段内联与本地 `inspect_err`；日志参数改 `bound.*`；`impl Drop` 未动。
- **`gpu_buffer.rs`**：分配块换一行（`let bound: BoundMemory = ...` 显式标注以用上 re-export），map 失败 `inspect_err` free，info! 参数改 `bound.*`；BDA 推导移入公共件但条件不变。
- **`one_shot_readback.rs`**：不动（豁免）。
