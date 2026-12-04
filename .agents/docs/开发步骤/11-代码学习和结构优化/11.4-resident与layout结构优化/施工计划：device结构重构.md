# 施工计划：device 结构重构（11.4 device 范围执行）

**状态：✅ 收官（2026-12-04，分支 `goal/11.4`）**——D1～D4 已实施、判定线 1～6 全过、7 按设计未测（无行为变化），见[判定线核销](11.4.D5-判定线核销与收尾.md)。本文件是 2026-12-04 用户「执行 plan-execute 做 11.4 优化，范围限定在 @device」的施工依据，与同目录登记计划《[施工计划：resident 与 layout 结构优化](施工计划：resident与layout结构优化.md)》**解耦**：本次只动 `ash_renderer/src/render/core/device/` 及其最小接线（`core/mod.rs`、`core/record/mod.rs`、`render/mod.rs` 重出口），resident/layout 的 11.4.2～11.4.6 全部顺延。任务面板见 [段 README](README.md)，施工记录见 `11.4.D1`～`11.4.D5`。

## 一句话说明

把 `render/core/device/` 按「低层设备服务」重新归位：修掉 `readback` 反向依赖 `core::record` 的分层违规（把 `barrier` 沉到 `device`）、把 `transfer/` 里「uploader 下只挂一个 image」的过度嵌套拍平并按「批次数据 / 块算术 / 提交 / 图像」四件事分文件、把 `memory/`（实为 buffer 的分配与形态）改名为 `buffer/` 并内部按「分配 / 物理形态」两组归类、把 817 行的 `context.rs` 按「结构+访问器 / 初始化 / 调试层」拆成目录。本段不改任何 Vulkan 行为、不改 WGSL/布局/BRP、不改 `render/mod.rs` 对外重出口的名字集合，只改文件归属、模块结构与内部 import 路径。

## 1. 背景与已核实事实

### 1.1 用户口径

用户原话：「我希望能从根源上整理重构 @device，看这些代码是否合适放这里。按照功能整理重排代码文件。各种 Buffer 使用整理归类」；「transfer 感觉结构很差，uploader 层下只有一个 image，transfer 也几乎只有 uploader 一个功能」；「要复检，要从根源上重构修复问题」。落点依据是《[代码生成规范](../../../../rules/代码生成规范.md)》§2.1（共享基础设施只放确实跨组复用、不承载特定业务流程的能力；底层不反向依赖上层；依赖单向无环）与 §2.2（一类型一文件）。

### 1.2 `device/` 现役结构（2026-12-04 实测，`wc -l`）

| 文件 | 行数 | 问题 |
|---|---|---|
| `mod.rs` | 8 | 六个子模块声明，正常 |
| `context.rs` | 817 | **上帝初始化**：`Context::new`（L144–~695，约 556 行）把 Entry→Instance→Surface→PhysicalDevice→Device→队列→调试层→能力查询全塞一个函数；文件另含 9 个访问器（L700–800）与 `Drop`（L802） |
| `memory/mod.rs` + 9 文件 | 27 / 共 ~900 | **名不副实且三态混装**：全在讲 buffer（`MemoryContract` 选内存类型、`BufferRole` 定用途、`GpuBuffer` 建 buffer、`FrameRings`/`FrameParity`/`ResidentBuffer` 是物理份数形态、`HostRead` 是回读能力），却叫 `memory`；"怎么分配"与"几份/什么形态"混在一层 |
| `ray_tracing.rs` | 136 | 纯能力门（`RayTracingCaps`/`RayTracingSupport` + `resolve`），不碰设备句柄，正常；本段不动 |
| `readback.rs` | 314 | **分层违规**：`use crate::render::core::record::barrier::{ImageBarrier, MemoryBarrierDesc}`——`core/mod.rs` 明确写「`device` 不依赖 core 里的其他目录」，此处反向依赖 `record` |
| `swapchain.rs` | 425 | 内聚（1 类型 + 3 小枚举 + 建链守卫），正常；本段不动 |
| `transfer/mod.rs` | 8 | 正常 |
| `transfer/types.rs` | 111 | 批次数据模型（`UploadBatch`/`CopyRegion`/…/`Ticket`）与 BCn 块算术（`block_bytes`/`level_bytes`/`is_block_compressed`）混装 |
| `transfer/uploader.rs` | 438 | `mod image;`（L13）指向 **单文件子目录** `uploader/image.rs`——正是用户批评的「uploader 层下只有一个 image」 |
| `transfer/uploader/image.rs` | 348 | 图像上传实现，被塞在 `uploader/` 下一层 |

### 1.3 已核实的关键事实

- `core/mod.rs` 头注声明「`device` 不依赖 core 里的其他目录」；`record` 头注「只往命令缓冲里写命令，不创建也不持有任何 Vulkan 对象」。`barrier.rs` 本身只 `use ash` 与 `std::slice`，无任何 record/binding 依赖，可自由下沉。
- 全树 `core::record::barrier` 引用 **17 个文件**（含 `readback.rs` 自身 + `record/{compute,fullscreen}.rs` + `frame/record.rs` + 8 个 `passes/**` + `ray_tracing/{mod,tlas}.rs`），下沉后统一改为 `core::device::barrier`。
- `device::memory::` 全树 import 全为**扁平**路径（无 `memory::<file>::` 深层路径），改名 `memory`→`buffer` 只需替换前缀；`render/mod.rs` L97–99 的 `pub use self::core::device::memory::{…}` 是唯一对外重出口。
- `block_bytes`/`level_bytes`/`is_block_compressed` 被 `resident/assets/{bcn,bcn_cache,images}.rs` 与 `driver/upload/batch.rs` 以 `device::transfer::{…}` 导入；拆分后 `transfer/mod.rs` 必须原样再导出，这些点零改动。
- `Context::new` 引用的 `GetModuleHandleW`/`VALIDATION_*`/`debug_callback`/`ContextInitGuard` 全在 `context.rs` 内，拆分是纯搬移，不改逻辑。

## 2. 范围与边界

做（按风险从低到高，见 §3）：

1. **`transfer/` 拍平 + 按功能分文件**：`transfer/uploader/image.rs` → `transfer/image.rs`（同级），删 `uploader.rs` 的 `mod image;`，`image.rs` 的 `super::super::types` → `super::batch`/`super::block`、`super::{distinct,Uploader}` → `super::uploader::{distinct,Uploader}`；`uploader.rs` 的 `device`/`graphics_queue`/`ticket_semaphore` 字段与 `distinct` 放宽到 `pub(super)`，顶部补 `use super::image;`。
2. **`transfer/types.rs` 拆两文件**：`batch.rs`（`Ticket`、`CopyRegion`、`StagingCopy`、`Release`、`StagingImageCopy`、`ImageRelease`、`UploadBatch`）与 `block.rs`（`block_bytes`/`level_bytes`/`is_block_compressed`）。`transfer/mod.rs` 重导出集合逐字保持不变。
3. **`memory/` → `buffer/` 并按功能分组**：`buffer/mod.rs` + `buffer/host_read.rs`（横跨两类）+ `buffer/allocation/{mod,contract,role,gpu_buffer,handle}.rs` + `buffer/form/{mod,frame_rings,frame_parity,resident_buffer,resident_usage}.rs`；`role.rs` 的 `BufferRole` 13 个变体按用途族加分段注释整理归类。全树 `device::memory::` → `device::buffer::`，`render/mod.rs` L97–99 改路径（名字集合不变）。
4. **`barrier.rs` 下沉 `device/` 修分层**：`core/record/barrier.rs` → `core/device/barrier.rs`；`record/mod.rs` 删 `mod barrier;`；17 个引用点的 `core::record::barrier` → `core::device::barrier`；`readback.rs` 用 `super::barrier`；`core/mod.rs` 依赖表补「`record` 依赖 `binding` 与 `device`」与「`device` 自带 `barrier`」。
5. **`context.rs` 拆目录**：`context/mod.rs`（`Context` 结构、`MAX_FRAMES_IN_FLIGHT`、`HeapBudgetReading`、访问器、`Drop`）+ `context/init.rs`（`Context::new` + `ContextInitGuard` + `GetModuleHandleW`）+ `context/debug.rs`（`VALIDATION_*` + `debug_callback`）。`render/mod.rs` L34 的 `context::{Context, MAX_FRAMES_IN_FLIGHT}` 不变。
6. 每个小步立即 `cargo check -p ash_renderer --all-targets`，作为即时门槛。

不做：

- **不改任何 Vulkan 行为、不改字段/方法体逻辑、不改 `unsafe` 块内容**；搬移时函数体逐字搬走。
- **不改 WGSL、UBO/记录布局、BRP 方法名与参数语义**。
- **不改 `render/mod.rs` 对外重出口的名字集合**（只改路径前缀 `memory`→`buffer`）；`ray_tracing.rs`、`swapchain.rs` 文件本段不动。
- **不接管 resident/layout**（11.4.2～11.4.6 顺延）与文件命名审查（11.6）。
- **不顺带把 `ray_tracing.rs` 改名为 `ray_tracing_support.rs`**（归 11.6）。
- **不引入新依赖**；`Cargo.toml` 不动。

## 3. 任务拆解

### D1 transfer 拍平 + types 拆分（低风险）

- `git mv transfer/uploader/image.rs transfer/image.rs`；`git mv transfer/types.rs transfer/batch.rs`，新建 `transfer/block.rs` 承接三个块算术函数。
- 改 `transfer/mod.rs`（`mod batch; mod block; mod image; mod uploader;` + 原样重导出）、`uploader.rs`（删 `mod image;`、`pub(super)` 三字段与 `distinct`、`use super::image;`、`use super::batch::{Ticket, UploadBatch};`）、`image.rs`（改 `use` 前缀）。
- 门槛：`cargo check -p ash_renderer --all-targets` 通过。

### D2 memory → buffer 分组（中风险）

- `git mv memory buffer`；再在 `buffer/` 内 `git mv` 出 `allocation/` 与 `form/` 两组，写两个 `mod.rs`。
- 改 4 处 device 内部引用（`context.rs`、`readback.rs`、`transfer/uploader.rs`、`buffer/mod.rs` 文档）+ 全树 `device::memory::` → `device::buffer::` + `render/mod.rs` L97–99。
- `role.rs` 按用途族（顶点/索引池、传输中转、宿主可见、设备 storage、加速结构）加分段注释。
- 门槛：`cargo check -p ash_renderer --all-targets` 与 `cargo test -p ash_renderer --lib` 通过。

### D3 barrier 下沉修分层（中风险）

- `git mv core/record/barrier.rs core/device/barrier.rs`；`record/mod.rs` 删声明；17 处 `core::record::barrier` → `core::device::barrier`；`readback.rs` 改 `super::barrier`。
- 改 `core/mod.rs` 依赖表说明（record 依赖 binding+device；device 含 barrier）。
- 门槛：`cargo check --all-targets` 通过；`grep -rn "record::barrier" ash_renderer/src` 为空。

### D4 context 拆目录（较高风险）

- `git mv device/context.rs device/context/mod.rs`；新建 `context/init.rs`、`context/debug.rs`，把 `new()`+`ContextInitGuard`+`GetModuleHandleW` 与 `VALIDATION_*`+`debug_callback` 搬过去，按需 `pub(super)` 并补各文件 `use`。
- 门槛：`cargo check --all-targets` 通过；`context.rs` 不存在、`context/mod.rs` 行数显著下降。

### D5 判定线核销与状态同步

- 跑 §4 全部判定线；写施工记录 `11.4.D1`…`D5`；三处状态同步（计划头 / 段 README / 路线图相关行）。

## 4. 判定线草案

1. `cargo check -p ash_renderer --all-targets` 零 error；`cargo test -p ash_renderer --lib` 全过，通过数不低于施工前基线。
2. `cargo clippy -p ash_renderer --all-targets` 零新增 warning。
3. **分层成立**：`grep -rn "record::barrier" ash_renderer/src` 为空；`grep -rn "crate::render::core::record" ash_renderer/src/render/core/device` 为空（device 不再反向依赖 record）；`grep -rn "device::memory" ash_renderer/src` 为空。
4. **重出口名字守恒**：`render/mod.rs` 对外 `pub use` 的 `device` 类型名集合不变（`Context`/`MAX_FRAMES_IN_FLIGHT`/`RayTracingCaps`/`RayTracingSupport`/`readback_*`/`OneShotReadback`/`block_bytes`/`Ticket`/`CopyRegion`/…/`Uploader`/`align_up`/`BufferHandle`/`BufferRole`/`GpuBuffer`/`HostRead`/`MemoryContract`/`Swapchain`/…）；`cargo test --lib` 内 `layout_contract` 17 契约测试全过。
5. **无过度嵌套**：不存在「只含单个 `.rs` 的子目录」；`transfer/` 四文件平铺。
6. **函数体零改动**：`git diff -M` 里被搬文件只出现 `use`/`mod`/可见性关键字/注释分段等路径类改动，`GpuBuffer`/`Uploader::submit_batch`/`Context::new` 的函数体 diff 为空（`git diff -M --stat` 成对 rename）。
7. **运行对照**：本段不改行为，运行期读数不适用；如实说明未测及原因（不把"没跑"写成"跑过"）。

## 5. 测试方案

- 编译与静态检查：判定线 1～2，每小步一次。
- 结构性核对：判定线 3、5、6（grep 三组 + 逐目录树 + `git diff -M --stat`）。
- 契约核对：判定线 4（`cargo test --lib layout`；重出口名字逐项比对）。
- 不跑运行期对照：改的是文件归属与内部路径，无可见行为变化；如实说明未测。

## 6. 待决与已定

已定：

- 本次为「device 范围执行」，与 resident/layout 登记计划解耦（用户 2026-12-04 指令）。
- `memory` → `buffer`（准确命名）+ 内部 `allocation/`·`form/` 两组（"分配" vs "物理形态"）。
- `barrier` 下沉 `device`：device 为最低层、barrier 零依赖且被 device 与 record 共用，由 device 拥有、record 消费，消除 device→record 反向依赖。
- `transfer/` 拍平为 `batch.rs`/`block.rs`/`uploader.rs`/`image.rs` 四文件平铺。
- `context` 拆 `mod.rs`/`init.rs`/`debug.rs`，`new()` 整块搬移不改逻辑。

待决（开工时钉明）：

- 无阻塞性待决；若现役代码与记录不符，以代码为准并在施工记录中订正。
