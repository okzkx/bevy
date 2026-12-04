# 施工计划：resident 与 layout 结构优化（11.4）

**状态：⬜ 已立案（2026-12-04 用户增补；同日按用户裁定放宽 D3 后重写范围）**——未开工。任务面板见 [段 README](README.md)（开工时建）。

2026-12-04 用户增补立案。本计划是本段唯一施工依据；实现细节回写段 README 与施工记录，不回写本文件。文中"实测"标注的路径、行数与引用数均于 2026-12-04 对 `ash_renderer` 工作树只读核实，读代码以现役版本为准。

## 一句话说明

把 `render/resident` 按《代码生成规范》§2.1 拆成"工具 / 通用常驻 / 业务流程"三层：`SlotAllocator` 与采样器键下沉 `core/device`；`surface_cache.rs`（GI 表）搬回 `passes/gi`；`image_spec` 与 `mesh_convert` 这类"bevy 资产 → 渲染器规格/字节"的纯转换下沉 `core`；`bcn` 烘焙与 `bcn_cache` 磁盘缓存是资产上传业务、搬进 `driver` 自己的模块；`bindless/frame_uniform/light_store/images/pool` 这些通用常驻资源留在 `resident`。同时给 `layout_registry.rs` 与 `layout_contract_tests.rs` 找一个不破坏单向依赖的家。本段**放宽了"只搬不改"**：允许改 import 路径、`mod` 声明、因路径失效的模块文档链接，以及 `bcn`/`bcn_cache` 的**可见性收窄**（`pub` → `pub(in crate::driver)`）与由此产生的交叉引用改写；仍不改任何类型名、字段、方法体、`static` 声明本体、错误与日志语义，不改 WGSL、布局与数据布局。

## 1. 背景与已核实事实

### 1.1 用户口径

用户原话：「我觉得 resident 里的工具相关应该放到 core，业务相关应该单独写成功能模块。现在全挤在这个持久化描述里」；追加要求「layout_registry / layout_contract_tests 可以放在 resident 或别的具体文件夹中吗」；并对 §6-D3 裁定「放宽'只搬不改'」——即本段**允许改动作**，不再局限于搬移。

落点依据是《[代码生成规范](../../../../rules/代码生成规范.md)》§2.1（共享基础设施只放确实跨组复用、且不承载特定业务流程的能力；底层不反向依赖上层；依赖单向无环；跨组交互通过窄接口完成）。不涉及 §2.2 的一类型一文件（归 11.3），也不涉及 §3 的注释文本（归 11.2）。

### 1.2 `resident` 现状：三层混装（实测）

`render/mod.rs` 第 1 行声明依赖规则「`core` ← `resident` ← `passes`」，`core/mod.rs` 第 19 行追加「`resident` 只用 `device` 与 `binding`」，`passes/mod.rs` 第 2 行写「只依赖 `core` 和 `resident`」。三层职责在 `resident` 里混装：

| 层 | 文件（实测规模） | 现状 |
|---|---|---|
| 纯工具 | `slot_allocator.rs`（114 行，模块注释自陈"纯 CPU 账面，不碰 Vulkan"）、`sampler.rs`（bevy 采样描述符 → `SamplerKey` → `VkSampler`） | 住在 `resident` 根，但 `passes/gbuffer/gbuffer_targets.rs:32`、`passes/post/bloom.rs:328`、`passes/post/smaa.rs:303` 都直接 `use crate::render::resident::sampler::…`——一个 pass 去碰 resident 下的工具，是位置错误的信号 |
| 通用常驻资源 | `tables/bindless_texture_table.rs`、`tables/frame_uniform_table.rs`、`tables/light_store.rs`；`assets/images.rs`、`pool.rs` | 合理，留在 `resident` |
| 渲染功能 | `tables/surface_cache.rs`（963 行：`GI_SET_DESC` + `GI_UBO_SIZE` 等 40 余个常量 + `SurfaceCacheUniformsData` + `pack_surface_cache_uniforms` + `SurfaceCacheTable`） | 注释自己写"描述符集 `gi`"，是 SCGI（`passes/gi`）的表，却住在全体常驻表的目录里 |

### 1.3 `assets` 内部同样是三层混装（放宽 D3 后的新增核实）

`assets/mod.rs` 六文件按职责再分：

| 层 | 文件 | 判据（实测） |
|---|---|---|
| 纯转换工具 | `image_spec.rs`（`ImageSpec` / `ImageSpecError` / `image_spec()` / `full_mip_chain()`）、`mesh_convert.rs`（`ConvertedMesh` / `MeshConvertError` / `convert_mesh()` / `VERTEX_STRIDE`） | 模块文档自陈"纯 CPU，不碰 Vulkan / 纯 CPU 字节整形，不调 Vulkan"；输入是 bevy `Image`/`Mesh`，输出是 Vulkan 规格与 staging 字节。`full_mip_chain` 还被 `passes/visibility/hiz.rs:34` 直接用 |
| 资产上传业务 | `bcn.rs`（烘焙：`TextureRole` / `BakedBcn` / `BakeError` / `bake()` / `has_alpha()` / `BAKE_VERSION`，依赖 `texpresso` 与 `texture-compressor` 两个压缩编码 crate）、`bcn_cache.rs`（磁盘缓存：`cache_key()` / `BcnCache`，读写 `assets/bcn_cache/` 目录） | 只有 `driver/upload.rs` 用：`bcn_direct()`（`upload.rs:736-758`）是唯一消费者，`BcnCache` 只作为 `UploadState` 的字段（`upload.rs:92`）懒建。全树其余引用为零 |
| 通用常驻资源 | `images.rs`（`GpuImage` 建图、`ImageCache`）、`pool.rs`（`MeshPool` / `MeshSlot` / `PoolRange` / `MaintenanceLedger` / `RecycleLedger`） | `pool.rs` 模块注释自陈只有三件事：bump 分配、资产身份驻留缓存、扩容迁移——是通用 mesh 驻留池，无 LOD 或任何上层的业务概念（实测 grep 无 `lod` 字样），留在 `resident` |

`driver/mod.rs` 的模块表（第 8-11 行）已声明"全部模块只消费 `crate::render` 重出口的类型"，`driver` 目前只有 `host` 与 `upload` 两个子模块。

### 1.4 两个"引用口径"文件：不是布局声明，是跨模块登记清单（实测）

- `layout_registry.rs` 本身不含任何布局逻辑，只是两张清单：`ALL_PIPELINES` 59 条、`ALL_SETS` 33 条，引用 `passes/**` 28 个文件与 `resident` 4 个文件里的 `pub(crate) static *_PIPELINE` / `*_SET_DESC`（全树该类声明 90 处）。它不挂 `cfg(test)`：`remote/census/layout_contract.rs` 的 BRP `ash_renderer/layout_contract` 运行期要读它。
- `layout_contract_tests.rs` 是唯一同时依赖 `ALL_PIPELINES` / `ALL_SETS` / `core::binding::table::Table` 的测试文件，用 `std::ptr::eq` 核对声明身份与"一个集 ↔ 一张表"。
- **不能整体塞进 `resident`**：`resident` 现在不知道任何 `passes` 里的 `*_PIPELINE`/`*_SET_DESC` 常量名；放进去立刻形成 `resident` ↔ `passes` 双向依赖，违反 §2.1 单向无环，也让 `passes/mod.rs` 的"只依赖 core 和 resident"失效。

### 1.5 与 11.1、11.2、11.3 的关系

- 与 **11.1（`FrameRings` / `ResidentBuffer` 分类）** 正交：11.1 改字段**类型**（取值在 `core/device/memory/`），本段改**文件居住位置**，不重叠。本段把 `resident_usage`/`resident_buffer` 的名字搬进 `core` 之后，"resident"一词在 `core` 里指"单份常驻"（数据库含义），与 `render::resident` 目录名不再重合，这是 11.1 遗留的命名歧义，本段正文与注释不改写。
- 与 **11.2（注释版本号清理）** 同改一批 `.rs`：本段每搬一个文件都要改它的路径、模块文档与 import 路径；`surface_cache.rs` 963 行与 `sampler`/`slot_allocator` 都在 11.2 的分片范围内。**并行会大面积同文件冲突**，时序按 §6-D4 钉死。
- 与 **11.3（一类型一文件）** 正交但同文件：11.3 的 B 片 = `render/resident/**` + `render/stats/**` + `render/frame/**`，与本段目标文件高度重叠（`surface_cache.rs`、`pool.rs`、`light_store.rs`）。§6-D5 给出两种时序方案。

## 2. 范围与边界

做：

1. **工具下沉 `core`**：`resident/slot_allocator.rs` → `core/device/slot_allocator.rs`（与 `device/memory/*` 同层：槽位账本是"谁写哪一行"的记账，不碰 Vulkan，`MemoryContract` 同款定位）；`resident/sampler.rs` → `core/device/sampler.rs`（设备级对象创建：`SamplerKey`/`create_sampler`/`anisotropy_settings`，与 `swapchain`/`readback` 同为设备服务）。改 6 个 import 点：`tables/bindless_texture_table.rs`、`tables/instance_table.rs`、`tables/light_store.rs`、`passes/gbuffer/gbuffer_targets.rs`、`passes/post/bloom.rs`、`passes/post/smaa.rs`；`render/mod.rs` 的重出口路径跟着改。
2. **转换工具下沉 `core`**：`assets/image_spec.rs` → `core/asset/image_spec.rs`、`assets/mesh_convert.rs` → `core/asset/mesh_convert.rs`，新增 `core/asset/mod.rs` 说明"bevy 资产 → 渲染器规格与 staging 字节的纯转换"。改引用点：`assets/images.rs`（`super::image_spec`）、`assets/pool.rs`（`crate::render::VERTEX_STRIDE` 改直指 `core::asset::mesh_convert`）、`assets/bcn.rs` 与 `bcn_cache.rs`（`super::image_spec`）、`passes/visibility/hiz.rs:34`、`passes/post/smaa.rs:181`、`tables/bindless_texture_table.rs:34`；`render/mod.rs` 重出口路径跟着改。
3. **GI 表回功能模块**：`resident/tables/surface_cache.rs` → `passes/gi/table.rs`（`GI_SET_DESC`、容量常量、`SurfaceCacheUniformsData`、`pack_surface_cache_uniforms`、`SurfaceCacheTable` 整块搬走）。`layout_registry.rs`、`layout_contract_tests.rs`、`render/mod.rs` 的引用跟着改；`tables/mod.rs` 的模块文档删掉 `surface_cache` 条目。
4. **资产上传业务搬进 `driver`**：`assets/bcn.rs` → `driver/assets/bcn.rs`、`assets/bcn_cache.rs` → `driver/assets/bcn_cache.rs`，新增 `driver/assets/mod.rs`（文档写"资产上传的业务侧：BCn 烘焙与磁盘缓存，服务 `upload` 的贴图腿"）。**可见性收窄**：`TextureRole` / `BakedBcn` / `BakeError` / `BAKE_VERSION` / `bake` / `has_alpha` / `cache_key` / `BcnCache` 的 `pub` → `pub(in crate::driver)`（`load`/`store`/`open`/`Default` 等方法随之收窄到同一可见性）；`ImageSpec` / `ImageSpecError` / `image_spec` / `full_mip_chain` / `ConvertedMesh` / `MeshConvertError` / `convert_mesh` / `VERTEX_STRIDE` 同理——只保留 `render` 内部与 `core` 之间需要的可见性，`core/asset` 的项若被 `resident`/`passes` 引用则保持 `pub(in crate::render)`。`render/mod.rs` 删除 `bake`/`BakedBcn`/`BakeError`/`TextureRole`/`has_alpha`/`cache_key`/`BcnCache` 七项重出口；`driver/upload.rs` 的 `use crate::render::{…}` 拆出 `use crate::driver::assets::{…}`。
5. **两个引用口径文件归位**：`render/layout_registry.rs` → `render/registry/mod.rs`（内容原样，补 `#[cfg(test)] mod tests;`），`render/layout_contract_tests.rs` → `render/registry/tests.rs`。登记处与 `passes`/`resident` 平级，依赖方向仍是"登记处 → 各模块"。`render/mod.rs` 重出口改指 `registry`，`remote/census/layout_contract.rs` 一行不用改。
6. **让"工具 / 通用常驻 / 业务"在目录上直接可读**：新增 `core/asset/mod.rs`、`driver/assets/mod.rs`；改写 `resident/mod.rs` 的模块表（只余 `tables` 与 `assets` 两层，`assets` 内只列 `images`/`pool`）、`core/mod.rs` 的目录表（加 `asset` 一行）与依赖说明、`driver/mod.rs` 的子模块表（加 `assets` 一行）、`passes/mod.rs` 若无需改动则不动。这些是**文档改动**，属"放宽"后的允许范围。
7. 每个小步立即 `cargo check -p ash_renderer --all-targets`，把"工具在 `core`、GI 表在 `passes/gi`、业务在上传链、路径全绿"作为即时门槛。

不做：

- **不改类型名、字段名/类型/顺序、方法体、`impl` 块内容、`static` 声明本体、派生宏集合、错误文案与日志文案**——包括 `SlotAllocator`、`SamplerKey`、`SurfaceCacheTable` 与 40 余个 `GI_*`/`RING_*`/`COUNTER_*` 常量、`MeshPool` 的分配/扩容逻辑。
- **不改注释文本**（那是 11.2 的口径）；搬移时模块文档随类型整块搬走，只允许改"路径本身失效"的文档链接与新增 `mod.rs` 的模块说明，并在施工记录里逐条列出。
- **不把 `bcn` 的烘焙算法或 `BcnCache` 的文件格式改写成通用能力**：它只服务本渲染器的贴图上传，不做成 `common` 下的通用压缩库。
- **不改 WGSL、UBO/记录布局、BRP 方法名与参数语义**；BRP `ash_renderer/layout_contract` 输出必须逐字段一致。
- **不做 `LightStore` 合成进 `LightClusterTable`**：11.3 计划 §6-D0 曾把该合并写作"另立一段（11.4）"，本段不接管，见 §6-D1。
- **不把 `SlotAllocator`/采样器并进 `core/device/memory/`**：它们不是 buffer，是槽位账与采样器对象，放 `memory/` 会让"memory 包 = 内存契约与 buffer"的边界失真。
- **不引入新依赖**（`texpresso` / `texture-compressor` 原样搬到 `driver` 侧使用，`Cargo.toml` 不动）。

## 3. 任务拆解

### 11.4.1 口径定稿与依赖图核实

主 Agent 独立完成：

1. 重扫引用点，与 §1.2～§1.4 的实测数核对，把差异写进记录：
   `grep -rn "resident::\(sampler\|slot_allocator\|tables::surface_cache\|assets::\(bcn\|bcn_cache\|image_spec\|mesh_convert\)\)" ash_renderer/src --include=*.rs`。
2. 定死新路径（§6-D2、§6-D3）与 `core/asset`、`driver/assets` 两个 `mod.rs` 的模块说明文本。
3. 记录基线：`cargo test -p ash_renderer --lib` 通过数、`cargo clippy -p ash_renderer --all-targets` 告警数，以及 BRP `ash_renderer/layout_contract` 的完整 JSON（判定线 4 的对照基线）。

### 11.4.2 工具下沉 `core`（sampler / slot_allocator）

- `git mv` 两个文件，改 `core/device/mod.rs` 的 `mod` 声明与 `render/mod.rs` 重出口，改 §2 做 1 列出的 6 个 import 点。
- 改 `passes`/`tables`/`assets` 里指向旧路径的模块文档链接。
- 即时门槛：`cargo check -p ash_renderer --all-targets` 通过；`cargo test -p ash_renderer --lib slot_allocator` 通过（自带 3 个单测）。

### 11.4.3 转换工具下沉 `core/asset`

- 新建 `core/asset/mod.rs`，`git mv` `image_spec.rs` 与 `mesh_convert.rs` 进去；`core/mod.rs` 加 `pub(super) mod asset;` 与目录表一行。
- 改 §2 做 2 列的引用点；`render/mod.rs` 重出口指向 `core::asset::*`。
- 即时门槛：`cargo check -p ash_renderer --all-targets` 通过；`cargo test -p ash_renderer --lib image_spec`（`full_mip_chain` 的 5 个断言）通过。

### 11.4.4 GI 表回 `passes/gi`

- `git mv resident/tables/surface_cache.rs passes/gi/table.rs`，改 `passes/gi/mod.rs` 的 `mod` 声明；`render/mod.rs` 的导出清单逐项照抄（含 `COUNTER_*` 全部常量）。
- 改 `layout_registry.rs` 的 `GI_SET_DESC` 引用与 `layout_contract_tests.rs` 的 `SurfaceCacheTable` 引用。
- 即时门槛：`cargo check -p ash_renderer --all-targets` 与 `cargo test -p ash_renderer --lib layout` 通过；`driver/host/init.rs`、`driver/host/frame/gi.rs`、`remote/features/gi.rs` 一行不改。

### 11.4.5 资产上传业务搬进 `driver/assets` 并收窄可见性

- 新建 `driver/assets/mod.rs`，`git mv` `bcn.rs` 与 `bcn_cache.rs` 进去（`bcn_cache.rs` 末尾的 `mod tests` 里 `use crate::render::resident::assets::bcn;` 改为 `super::bcn`）。
- 可见性收窄：逐项把 `pub` 改成 `pub(in crate::driver)`（`driver/assets` 内的项只服务 `upload`）；`TextureRole::target_format` 等关联方法随之收窄。
- `driver/upload.rs`：把 `bake`/`BakedBcn`/`BakeError`/`TextureRole`/`has_alpha`/`cache_key`/`BcnCache` 从 `use crate::render::{…}` 里移出，改为 `use crate::driver::assets::{…}`。
- `render/mod.rs`：删掉七项 `bcn` 重出口；`resident/assets/mod.rs` 删掉两条 `mod`，`resident/mod.rs` 的模块表改写。
- 即时门槛：`cargo check -p ash_renderer --all-targets` 通过；`cargo test -p ash_renderer --lib bcn`（烘焙 4 个 + 缓存往返与损坏恢复 4 个）通过；`grep -rn "render::resident::assets::bcn" ash_renderer/src` 为空。

### 11.4.6 登记清单归位 `registry`

- `git mv render/layout_registry.rs render/registry/mod.rs`；`git mv render/layout_contract_tests.rs render/registry/tests.rs`，`registry/mod.rs` 末尾加 `#[cfg(test)] mod tests;`。
- `render/mod.rs`：`mod layout_registry;` + `#[cfg(test)] mod layout_contract_tests;` → `mod registry;`，重出口改指 `registry`。
- 改三处模块文档里的旧路径引用：`remote/census/layout_contract.rs` 第 3 行、`core/binding/table.rs` 第 14 行、`resident/tables/mod.rs`（若已随 11.2 改过，以现役文本为准）。
- 即时门槛：`cargo test -p ash_renderer --lib` 全过（`registry/tests.rs` 里 12 个契约测试全部运行）。

### 11.4.7 判定线核销与状态同步

- 跑 §4 全部判定线，逐条记录数值与命令输出。
- 施工记录：`11.4.1-口径与依赖图.md`、`11.4.2-工具下沉core.md`、`11.4.3-转换工具下沉.md`、`11.4.4-GI表归位.md`、`11.4.5-资产上传业务搬入driver.md`、`11.4.6-登记清单归位.md`、`11.4.7-判定线核销.md`（可按实际合并，但判定线数据单独成篇）。
- 三处状态同步（计划头 / 段 README / 路线图）。

## 4. 判定线草案

1. `cargo check -p ash_renderer --all-targets` 零 error；`cargo test -p ash_renderer --lib` 全过，通过数不低于施工前基线（基线实数记录在 11.4.1）。
2. `cargo clippy -p ash_renderer --all-targets` 零新增 warning（基线一并记录；11.2 若已引入既有告警，按既有数比对）。
3. **依赖分层成立**：
   - `grep -rn "resident::\(sampler\|slot_allocator\|tables::surface_cache\|assets::\(bcn\|bcn_cache\|image_spec\|mesh_convert\)\)" ash_renderer/src` 为空；
   - `core` 下的文件不含 `render::passes`、`render::resident`、`driver` 任一路径引用（`grep -rn "render::\(passes\|resident\)\|crate::driver" ash_renderer/src/render/core` 为空）；
   - `render` 下的文件不含 `crate::driver` 引用（即 `bcn` 已彻底离开 `render`）：`grep -rn "crate::driver" ash_renderer/src/render` 为空；
   - `texpresso` / `texture-compressor` 只在 `driver/assets/**` 被引用：`grep -rln "texpresso\|texture_compressor" ash_renderer/src` 只列出 `driver/assets`。
4. **BRP 契约不变**：BRP `ash_renderer/layout_contract` 输出与 11.4.1 基线 JSON 逐字段一致（`sets` 33 条、`pipelines` 59 条，`name` 集合相同）；`registry/tests.rs` 的 12 个契约测试全过。
5. **只搬 + 有限改动的 diff 口径**：每个新增/删除文件对都是成对的 `git mv`；被搬文件的内容 diff 只含路径类改动（`use`、模块文档链接、`mod` 声明、可见性关键字）与 §2 列出的 `pub(in …)` 收窄，`SurfaceCacheTable`/`SlotAllocator`/`SamplerKey`/`MeshPool`/`bake` 的函数体 `git diff` 为空；`git status` 只出现 `ash_renderer/**/*.rs`、`ash_renderer/Cargo.toml`（若无需改动则不应出现）与本期文档。
6. **零行为变化**：不改 WGSL、UBO/记录布局、数据布局、BRP 方法名与参数语义；帧录制顺序与 pass 集合不变；BCn 缓存文件格式（`MAGIC`/`HEADER_LEN`/`BAKE_VERSION`）逐字节不变，旧缓存仍可命中。
7. **运行对照**：本段不进二进制行为变化，运行期读数不适用；如实说明未测并给出原因（不把"没跑"写成"跑过"）。加分项：跑一次 `--size 50` 加载，核对 `frame_stats` 与施工前一致、`bcn_count` 不变。

## 5. 测试方案

- 编译与静态检查：判定线 1～2，每小步一次。
- 结构性核对：判定线 3、5（grep 四组 + `git diff` 逐文件 + `git status` 文件范围）。
- 契约核对：判定线 4（`registry/tests.rs` 12 个测试 + BRP JSON 对照）；判定线 6 的缓存格式核对（`bcn/bcn_cache` 测试内的 `cache_round_trip`/损坏恢复）。
- 质量抽验：主 Agent 读改动后的 `render/core/`、`render/resident/mod.rs`、`driver/assets/mod.rs`、`render/registry/mod.rs`，核对各 `mod.rs` 的模块表与依赖说明是否仍成立。
- **不跑运行期对照**：本段改的是文件归属与可见性，无可见行为变化；如实说明未测并给出原因。

## 6. 待决与已定

已定：

- 规则正本 = 《代码生成规范》§2.1，不另立规则（§1.1）。
- 工具下沉 `core`、GI 表回 `passes/gi`、资产上传业务搬 `driver`、登记清单进 `render/registry/`（§2 做 1～5）。
- **放宽"只搬不改"（2026-12-04 用户裁定）**：允许可见性收窄（§2 做 4）、允许改写 `mod.rs` 模块说明、允许调整 `render/mod.rs` 重出口集合；仍禁止改类型名/字段/方法体/文案。
- **D3 已闭**（原"`resident/assets` 是否另立"）：本段一并做，口径见 §2 做 2、做 4 与 §4 判定线 3。

待决（开工时钉明）：

- **D1 与 11.3 计划 §6-D0 的"11.4"撞号**：11.3 计划原文把"`LightStore` 合成进 `LightClusterTable`"写作"另立一段（11.4）"，而本段编号为"resident 与 layout 结构优化"。已把 11.3 计划 §6-D0 与 11.3 段 README 改指"另立段（编号待定）"；本段不接管该合并。
- **D2 工具新路径命名**：`core/device/slot_allocator.rs` + `core/device/sampler.rs`（首选，与 `swapchain`/`readback`/`transfer` 平级）vs 各自成目录。倾向首选。
- **D2' 转换工具新路径命名**：`core/asset/`（首选，按"资产 → 渲染器"输入侧语义命名，与 `core/target`（输出侧附件）对称）vs `core/convert/` vs 并入 `core/device/`（不推荐，转换不碰设备对象）。
- **D4 与 11.2 的时序**：两段同改这批 `.rs`。倾向**先收官 11.2 再开工本段**（11.2 正在施工中，分支 `goal/11.2`）；若必须并行，本段从 11.4.6（登记清单，无注释改动）先做。
- **D5 与 11.3 的时序**：11.3（B 片 = `render/resident/**`）与本段目标文件重叠。倾向**本段先做**（是 11.3 的前置归位；`surface_cache.rs` 的 10 个顶层共享类型在 `passes/gi/table.rs` 里做一类型一文件，语义比在 resident 下更清楚）；若用户要求先做 11.3，则本段在其后按新路径重扫引用。
- **D6 `passes/gi/table.rs` 的 `mod` 声明位置**：`passes/gi/mod.rs` 里 `pub(crate) mod table;` 与 `GI_SET_DESC` 的 `pub(crate) static` 可见性保持原样；若 11.3 已把 `gi/mod.rs` 目录化，按其结果定。
- **D7 可见性收窄的边界**：`bcn` 的 `BAKE_VERSION` 是否也需要收窄（`bcn_cache` 在同模块内用、外部无人用）；`VERTEX_STRIDE`、`ImageSpec` 等 `core/asset` 项是否保持 `pub(in crate::render)` 供 `render` 外部（`driver/upload.rs`、`overlay`）经重出口使用。开工时逐项定，原则是"只保留真实使用者所在层级所需的可见性"。
