# 施工计划：公共底座与 Vulkan 核心设施重构

> 所属步骤：[步骤 13：全项目分模块重构](../README.md) ｜ 段入口：[13.1 README](README.md) ｜ 总纲：[施工计划：全项目分模块重构总纲](../施工计划：全项目分模块重构总纲.md)
> 状态：✅ 已收官（2026-12-15，四项任务与双场景 release 核销全过）

**一句话说明**：本计划规划重构 `ash_renderer` 最底层的 `common/`（4 文件）、`render/core/`（58 文件）、5 个公共着色器与 `Cargo.toml`：先根治 `Context::new` pNext 同链违规、`Uploader::new` 半建泄漏与 `core → passes` 反向依赖三项 P0 底座缺陷，再修复 `ImageBarrier`/`Swapchain`/`OneShotReadback`/`image_upload`/`DescriptorWriter` 同步与越界隐患，同时下沉全仓 6 项高频复用的标准件（LE 读取、PPM、一次性图像初始化、36B 顶点管线、描述符池分配、栈绑定）并拆解 645 行 `context/init.rs` 与 442 行 `swapchain.rs`、清零底座死代码与失真注释，为 `13.2`～`13.11` 提供零漏洞的共享基础设施；本段不改变渲染算法，不提前重构上层功能模块。

---

## 1. 覆盖范围与现役问题实证

覆盖目标：`src/common/`（4）、`src/render/core/`（58）、`Cargo.toml`、`shaders/common/{frame,fullscreen,instance,mesh,lod_pick}.wgsl`（完整清单见[全量源码诊断报告 §3.1](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)）。

### 1.1 P0 规范违规、资源泄漏与分层反转
- **`core/device/context/init.rs:260-272`**：pNext 同时挂载 `PhysicalDeviceVulkan12Features` 与 `PhysicalDeviceBufferDeviceAddressFeatures`，直接违反 Vulkan 规范 `VUID-VkPhysicalDeviceFeatures2-pNext-02830`；`:485-488` 未检查物理设备支持即盲启 `texture_compression_bc`；`:106` 未校验实例扩展存在即无条件开启 `VK_EXT_debug_utils`；`:565` 存在不必要的 `std::mem::transmute`。
- **`core/transfer/uploader.rs:71-104`**：`Uploader::new` 先创建 `command_pool`，若后续 `blit_pool` 或 command buffer 分配失败则直接 `?` 返回，泄漏已建句柄（同步核销[待修复清单 §3.4](../../待修复清单/待修复清单.md)最后一项未闭环条目）；`:57,132` 裸传多个设备句柄而非 `&Context`。
- **`core/port_error.rs:111` 反向依赖上层 `passes::ibl::half_to_f32`**：打破 `core` 独立底座底线；同时 `passes/gi` 横向引用 `passes/ibl/octahedral.rs`。

### 1.2 P1 同步、交换链、回读与描述符缺陷
- **`core/sync/barrier.rs:173-195,205-245`**：`ImageBarrier::record_with_memory` 静默忽略 `MemoryBarrierDesc::{src_stage,dst_stage}`（迫使 `depth_read_only_to_attachment` 硬编码 `COLOR_ATTACHMENT_OUTPUT` 兜底），且每次调用堆分配 `Vec`。
- **`core/device/swapchain.rs:149,186,314`**：未拒绝 0×0 extent（触发 `VUID-01689`）；`:186` 未校验支持列表即盲选 `OPAQUE` compositeAlpha；`:314` `destroy()` 忘清 `self.images`。
- **`core/transfer/one_shot_readback.rs:69,162,253,351`**：`readback_buffer`/`readback_image_region` 缺少 `byte_size` 越界与 4 字节对齐校验；`fill_device_buffer_ranges` 接受裸 `vk::Buffer` 却标记安全且未校验 4B 对齐；`:162` 允许源布局为 `UNDEFINED`；内部重复造了 `OneShotCmd` 与 60 行手写 staging（应复用 `GpuBuffer(Readback)`）。
- **`core/transfer/image_upload.rs:316`**：blit 收尾屏障漏掉 `COMPUTE_SHADER` 阶段掩码，且在循环内逐图发 `2N` 道零碎屏障而非批提交。
- **`core/binding/descriptor_writer.rs:168-173`**：判空逻辑把空 `Sampler` 误报为 `Image` 错误，且对 Acceleration Structure 写项做二次遍历。
- **`core/render_target/color.rs`**：`ColorTarget::new_storage_sampled` 未校验 `TRANSFER_DST` 格式特性位。

### 1.3 跨模块重复代码与死代码/注释债务
- **6 处高度重复缺标准件**：① 5 处 `bcn_cache` 手写 LE 切片读取含 `.expect()`；② `frame_dump.rs:66` 与 `ray_tracing_port.rs:212` 重复手写 PPM 且带 `.expect()`；③ 跨 `ssao`/`reflection`/`gi` 重复 ~250 行一次性 `UNDEFINED → 目标布局 + 清零` 逻辑；④ `post/` 5 处重复手写描述符池创建/分配；⑤ `gbuffer` 与 `transparent` 重复 80 行 36B 4 属性顶点管线样板；⑥ 热路径 `record/compute.rs`/`graphics.rs` 绑定描述符集每调用堆分配 `Vec`。
- **死代码与冗余依赖**：`frame_parity::{buffer_mut,iter_mut}`（`:49,61`）、`resident_buffer::{usage,write_init}`（`:16,53,63`）、`resident_usage::is_host_written`（`:29`）、`one_shot_readback::fill_device_buffers`（`:148`）、`transfer/batch::{Release,ImageRelease,releases,image_releases}`（0 生产者）、`Cargo.toml:61-62` `[dev-dependencies] naga`（0 使用）。
- **`#[allow]` 与失真注释**：`record/compute.rs:168` `#[allow(too_many_arguments)]`；`shaders/common/frame.wgsl:1,4` 错写 `336B`（实际 352B）；`fullscreen.rs:22` 错写“无 push 常量”；`image_spec.rs`/`mesh_convert.rs`/`instance.wgsl` 引用已失效旧路径；`buffer_handle.rs:16` 拼写错误；`frame.wgsl`/`mesh.wgsl` 残留步骤号。

---

## 2. 目标模块与目录结构

- `src/common/`：
  - `bytes.rs`：补充对称小端读取器（`read_u16_le`/`read_u32_le`/`read_u64_le`/`read_f32_le` 返回 `Option` / `Result`）与从 `passes::ibl` 下沉的 `half_to_f32`（`passes::ibl` 留过渡 re-export 至 `13.5`）。
  - `ppm.rs`（新增）：零 `expect` 的 RGB8/RGBA8 → PPM 序列化与写盘助手，服务 `frame_dump` 与 `ray_tracing_port`。
  - `once_log.rs`（新增）：轻量 `OnceLog` 封装，供后续段替换散落各处的 `Local<bool>` 一次性告警样板。
- `src/render/core/`：
  - `math/octahedral.rs`（新增）：承接从 `passes/ibl/octahedral.rs` 下沉的八面体法线编解码（同时切断 `gi → ibl` 横向依赖）。
  - `device/context/`：把 645 行 `init.rs` 拆为 `instance.rs`（实例/调试扩展探测）、`physical_device.rs`（物理设备打分与特性校验）、`init.rs`（逻辑设备与队列装配，移除 `transmute`）。
  - `device/swapchain/`（或 `swapchain.rs` + `swapchain_format.rs`）：控制单文件 <300 行，补 0 尺寸守卫、`compositeAlpha` 探测、`destroy` 清空 `images`。
  - `device/one_shot_image.rs`（新增）：统一的一次性 `transition_from_undefined` 与 `transition_and_clear_images`（合并单次 submit + 清零后同步屏障）。
  - `sync/barrier/`：拆 `image_barrier.rs` + `memory_barrier.rs`，`record_with_memory` 聚合每条内存屏障真实 `src_stage`/`dst_stage` 且使用栈数组零堆分配。
  - `binding/`：新增描述符池单集/多集分配助手；修正 `DescriptorWriter` 句柄判空与 AS 单趟写入。
  - `pipeline/graphics.rs`：新增共享 36B 4 属性顶点输入布局构建器、`OwnedPipeline` RAII 封装与统一 `name_object` 调试命名助手。
  - `record/`：`DescriptorSet` 绑定改用 `[vk::DescriptorSet; 8]` 栈数组零分配；`compute.rs` 抽 `IndirectSlice` 消除 `#[allow(too_many_arguments)]`。

---

## 3. 分任务施工拆解

### `13.1.1` P0 规范/泄漏止血与反向依赖解环
1. 修复 `context/init.rs:260-272`：统一通过 `PhysicalDeviceVulkan12Features.buffer_device_address` 开启 BDA，删除重复挂链的 `PhysicalDeviceBufferDeviceAddressFeatures`，消除 `VUID-02830`。
2. `context/init.rs:485-488`：显式检查 `features.texture_compression_bc == vk::TRUE`，不支持则按 `System错误处理规范` 返回明确 `Err`；`:106` 检测可用实例扩展后再决定启用 `VK_EXT_debug_utils`。
3. `transfer/uploader.rs:71-104`：为 `command_pool`/`blit_pool` 构造引入局部 RAII 守卫（或失败回滚销毁），确保 `Uploader::new` 任意分支出错零句柄泄漏；`:57,132` 签名改收 `&Context`。
4. 下沉 `half_to_f32` 至 `common::bytes`，下沉 `octahedral` 至 `render/core/math/octahedral.rs`；修改 `core/port_error.rs:111` 指向 `common::bytes::half_to_f32`（`passes/ibl` 暂保留 `pub use` 过渡重导出，不破上游编译）。

### `13.1.2` 核心同步、交换链、回读与描述符缺陷修复
1. 重写 `ImageBarrier::record_with_memory`：将每条 `MemoryBarrierDesc` 的 `src_stage`/`dst_stage` 按位并入实际提交的阶段掩码（消除静默忽略与 `depth_read_only_to_attachment` 的 `COLOR_ATTACHMENT_OUTPUT` 硬编码兜底），并用固定容量栈数组避免每帧堆分配。
2. 修复 `Swapchain`：拒绝 `width == 0 || height == 0` 的创建/重建请求；从 `capabilities.supported_composite_alpha` 选择可用模式（优先 `OPAQUE`）；`destroy()` 末尾执行 `self.images.clear()`。
3. 重构 `one_shot_readback.rs`：复用 `GpuBuffer(Readback)` 替换 60 行手写 staging，统一 `OneShotCmd`；为 `readback_buffer`/`readback_image_region`/`fill_device_buffer_ranges` 增加 `byte_size` 越界检查、4 字节对齐检查与非 `UNDEFINED` 源布局守卫。
4. 修复 `image_upload.rs:316`：blit 收尾阶段掩码补齐 `COMPUTE_SHADER`，将循环内逐图 `2N` 屏障合并为整批提交；修复 `descriptor_writer.rs:168-173` 空句柄分类与 AS 单趟收集；在 `ColorTarget::new_storage_sampled` 中补齐 `TRANSFER_DST` 格式特性校验。

### `13.1.3` 下沉 6 项全仓共享底座标准件
1. `common/bytes.rs` 新增对称 LE 读取函数 + 单测（覆盖越界返回 `None`/`Err`）。
2. `common/ppm.rs` 新增零 `expect` PPM 编码与写盘接口 + 单测。
3. `common/once_log.rs` 新增 `OnceLog` 轻量标记类型 + 单测。
4. `core/device/one_shot_image.rs` 提供一次性图像转布局与批量清零接口（合并单次 submit 并附收尾同步屏障）。
5. `core/binding/` 新增标准描述符池/集分配助手；`core/pipeline/graphics.rs` 新增共享 36B 4 属性顶点管线构建器、`OwnedPipeline` 与 `name_object`。
6. `core/record/` 描述符集绑定切至栈数组 `[vk::DescriptorSet; 8]`（超 8 集返回结构化错误或回退）；`record/compute.rs` 抽 `IndirectSlice` 去掉 `#[allow(too_many_arguments)]`。

### `13.1.4` 大文件拆分、死代码与 `#[allow]` 清零及底座注释订正
1. 拆分 `context/init.rs`（645L → `instance.rs` + `physical_device.rs` + `init.rs`，同步消除 `:565` `transmute`）、`swapchain.rs`（442L）、`barrier/` 与 `port_error.rs`。
2. 删净已确认零调用的死代码：`frame_parity::{buffer_mut,iter_mut}`、`resident_buffer::{usage,write_init}`、`resident_usage::is_host_written`、`one_shot_readback::fill_device_buffers`、`transfer/batch::{Release,ImageRelease,releases,image_releases}`，并移除 `Cargo.toml:61-62` 未使用的 `[dev-dependencies] naga`。
3. 全面订正失真注释与步骤号残留：`shaders/common/frame.wgsl:1,4`（`336B→352B` 及步骤号）、`mesh.wgsl`、`instance.wgsl`、`fullscreen.rs:22`、`image_spec.rs`、`mesh_convert.rs`、`buffer_handle.rs:16`。

---

## 4. 判定线草案

1. **反向依赖归零**：静态检索 `src/render/core/` 不含任何 `passes::` 或 `resident::` 引用。
2. **P0 闭环**：Validation Layer（含 SyncVal）启动与退出 **0 `VUID-02830`**、**0 核心 VUID**；`Uploader::new` 失败路径与 `Swapchain` 0 尺寸/清理路径有单测验证。
3. **同步与零分配验证**：`ImageBarrier::record_with_memory` 单测覆盖阶段掩码聚合；`one_shot_readback` 越界/未对齐/`UNDEFINED` 反例单测全绿。
4. **标准件就绪**：6 项底座标准件具备完整单元测试并可通过编译与 `clippy -D warnings`。
5. **死代码与依赖清理**：确认移除全部 6 处底座死代码与 `[dev-dependencies] naga`，`common/` 与 `render/core/` 非白名单 `#[allow]` 归 0。
6. **回归无退化**：`cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿，Sponza/Emerald 默认渲染画面与性能持平 `13.0` 基线。

---

## 5. 边界（本段明确不做）

- 不在本段批量替换 `passes/`、`overlay/`、`remote/` 对新标准件的调用（仅保证编译过渡兼容，由 `13.2`～`13.10` 在各自模块内替换落地）。
- 不修改 `BufferRole` 枚举语义（特别保留 `BufferRole::ShadowCounts` 以保证与 `12.3 GI` / `12.4 Shadow` 无缝兼容）。
- 不修改 `FrameUniforms` 352B 布局或任何 Shader 计算公式。

---

## 6. 待拍板点

- 关联 [总纲 D5](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认)：确认将 `待修复清单 §3.4` 残留的 `Uploader::new` 半建守卫在本段一并关闭。

---

## 7. 风险与回退

- **风险**：`ImageBarrier::record_with_memory` 修正阶段掩码后，若某上层调用方原本传入了不完整 `MemoryBarrierDesc`，可能在 SyncVal 下提前暴露既有同步隐患。
- **应对**：严格按 SyncVal 报错逐项排查——若是调用方本身掩码遗漏，如实登记并在本段或对应上层段明确修复，绝不用放宽掩码去掩盖真隐患。
- **回退**：建议将 `13.1.1`～`13.1.4` 拆分为 4 笔逻辑清晰的原子提交（P0 止血 / 同步缺陷修复 / 新标准件下沉 / 拆分与死代码清理），任一子项可独立回退。

---

## 8. 参考材料

- [全量源码诊断报告 §3.1](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- [待修复清单 §3.4](../../待修复清单/待修复清单.md)
- [AI 代码生成规范](../../../../rules/代码生成规范.md)
- [System 错误处理规范](../../../../rules/System错误处理规范.md)
