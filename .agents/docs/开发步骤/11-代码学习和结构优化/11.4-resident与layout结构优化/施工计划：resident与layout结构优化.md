# 施工计划：resident 与 layout 结构优化（11.4）

**状态：✅ 收官（2026-12-10，分支 `goal/11.4`；2026-12-04 用户增补，同日按 11.2、11.3 收官后的现役代码重新计划）**。施工记录见同目录 `11.4.1-口径与依赖图.md`～`11.4.7-判定线核销.md`。任务面板见 [段 README](README.md)。

2026-12-04 用户增补立案；11.2、11.3 收官后按现役工作树重新计划。本计划是本段唯一施工依据；实现细节回写段 README 与施工记录，不回写本文件。文中"实测"标注的路径、行数与引用数均于 2026-12-04 对 `ash_renderer` 工作树只读核实（`ALL_PIPELINES` 57 条 / `ALL_SETS` 33 条 / 契约测试 17 个 / 全树 `*_PIPELINE|*_SET_DESC` 静态声明 90 处），读代码以现役版本为准。

## 一句话说明

把 `render/resident` 按《代码生成规范》§2.1 拆成"工具 / 通用常驻 / 业务流程"三层：`SlotAllocator` 与采样器键下沉 `core/device`；`surface_cache.rs`（GI 表）搬回 `passes/gi`；`image_spec` 与 `mesh_convert` 这类"bevy 资产 → 渲染器规格/字节"的纯转换下沉 `core/asset`；`bcn` 烘焙与 `bcn_cache` 磁盘缓存是资产上传业务、搬进 `driver/assets`；`bindless/frame_uniform/instance/light_store` 与 `images/pool` 这些通用常驻资源留在 `resident`；`layout_registry.rs` 与 `layout_contract_tests.rs` 移入与 `passes`/`resident` 平级的 `render/registry/`。本段**放宽了"只搬不改"**：允许改 import 路径、`mod` 声明、因路径失效的模块说明，以及 `bcn`/`bcn_cache` 的**可见性收窄**（`pub` → `pub(in crate::driver)`）；仍不改任何类型名、字段、方法体、`static` 声明本体、错误与日志语义，不改 WGSL、布局与数据布局；`instance_table`（1021 行通用常驻表）留 `resident`，`render/ray_tracing`（求交器注册表）本段不搬。

## 1. 背景与已核实事实

### 1.1 用户口径

用户原话：「我觉得 resident 里的工具相关应该放到 core，业务相关应该单独写成功能模块。现在全挤在这个持久化描述里」；追加要求「layout_registry / layout_contract_tests 可以放在 resident 或别的具体文件夹中吗」；并对 §6-D3 裁定「放宽'只搬不改'」——即本段**允许改动作**，不再局限于搬移。

落点依据是《[代码生成规范](../../../../rules/代码生成规范.md)》§2.1（共享基础设施只放确实跨组复用、且不承载特定业务流程的能力；底层不反向依赖上层；依赖单向无环；跨组交互通过窄接口完成）。不涉及 §2.2 的一类型一文件（归 11.3，已收官），也不涉及 §3 的注释文本（归 11.2，已收官）。

### 1.2 `resident` 现状：三层混装（实测）

`render/mod.rs` 依赖规则「`core` ← `resident` ← `passes`」，`core/mod.rs` 追加「`resident` 只用 `device` 与 `binding`」，`passes/mod.rs` 写「只依赖 `core` 和 `resident`」。三层职责在 `resident` 里混装（行数为现役 `wc -l`）：

| 层 | 文件（实测规模） | 现状 |
|---|---|---|
| 纯工具 | `slot_allocator.rs`（114 行，模块注释自陈"纯 CPU 账面，不碰 Vulkan"）、`sampler.rs`（162 行，bevy 采样描述符 → `SamplerKey` → `VkSampler`） | 住在 `resident` 根，但 `passes/gbuffer/gbuffer_targets.rs`、`passes/post/bloom.rs`、`passes/post/smaa.rs` 都直接 `use crate::render::resident::sampler::…`——一个 pass 去碰 resident 下的工具，是位置错误的信号 |
| 通用常驻资源 | `tables/bindless_texture_table.rs`（441）、`tables/frame_uniform_table.rs`（320）、`tables/instance_table.rs`（1021）、`tables/light_store.rs`（354）；`assets/images.rs`（352）、`assets/pool.rs`（528） | 合理，留在 `resident`。`instance_table` 是 1021 行的通用实例表，**不是**某个 pass 的表，必须留在 `resident`（旧稿曾误把它挪出，已订正） |
| 渲染功能 | `tables/surface_cache.rs`（960 行：`GI_SET_DESC` + `GI_UBO_SIZE` 等 40 余个常量 + `SurfaceCacheUniformsData` + `pack_surface_cache_uniforms` + `SurfaceCacheTable`） | 注释自己写"描述符集 `gi`"，是 SCGI（`passes/gi`）的表，却住在全体常驻表的目录里 |

### 1.3 `assets` 内部同样是三层混装（放宽 D3 后的核实）

`resident/assets/mod.rs` 六文件按职责再分：

| 层 | 文件 | 判据（实测） |
|---|---|---|
| 纯转换工具 | `image_spec.rs`（108 行：`ImageSpec` / `ImageSpecError` / `image_spec()` / `full_mip_chain()`）、`mesh_convert.rs`（209 行：`ConvertedMesh` / `MeshConvertError` / `convert_mesh()` / `VERTEX_STRIDE`） | 模块文档自陈"纯 CPU，不碰 Vulkan / 纯 CPU 字节整形，不调 Vulkan"；输入是 bevy `Image`/`Mesh`，输出是 Vulkan 规格与 staging 字节 |
| 资产上传业务 | `bcn.rs`（387 行：烘焙 `TextureRole` / `BakedBcn` / `BakeError` / `bake()` / `has_alpha()` / `BAKE_VERSION`，依赖 `texpresso` 与 `texture-compressor` 两个压缩编码 crate）、`bcn_cache.rs`（191 行：磁盘缓存 `cache_key()` / `BcnCache`，读写 `assets/bcn_cache/` 目录） | 只有 `driver/upload/` 用：`prepare.rs`、`scan.rs`、`mod.rs` 引用，全树其余引用为零 |
| 通用常驻资源 | `images.rs`（352 行：`GpuImage` 建图、`ImageCache`）、`pool.rs`（528 行：`MeshPool` / `MeshSlot` / `PoolRange` / `MaintenanceLedger` / `RecycleLedger`） | `pool.rs` 模块注释自陈只有三件事：bump 分配、资产身份驻留缓存、扩容迁移——是通用 mesh 驻留池，无 LOD 或任何上层的业务概念，留在 `resident` |

`driver/mod.rs` 的模块表已声明"全部模块只消费 `crate::render` 重出口的类型"；`driver` 现有子模块为 `diagnostics`/`drawlist`/`render_loop`/`upload`/`view` 五个目录与 `lifecycle`/`pacing`/`resize`/`ring`/`streaming` 五个文件（**没有** `host/` 目录，`upload` 是目录不是单文件——旧稿的 `driver/host/init.rs`、`driver/host/frame/gi.rs`、`driver/upload.rs` 路径已全部过时，现役为 `driver/lifecycle.rs`、`driver/render_loop/prepare/gi.rs`、`driver/upload/*.rs`）。

### 1.4 两个"引用口径"文件：不是布局声明，是跨模块登记清单（实测）

- `layout_registry.rs` 本身不含任何布局逻辑，只是两张清单：`ALL_PIPELINES` 57 条、`ALL_SETS` 33 条，引用 `passes/**` 与 `resident` 里各文件的 `pub(crate) static *_PIPELINE` / `*_SET_DESC`（全树该类静态声明 90 处）。它不挂 `cfg(test)`：`remote/census/layout_contract.rs` 的 BRP `ash_renderer/layout_contract` 运行期要读它。
- `layout_contract_tests.rs` 是唯一同时依赖 `ALL_PIPELINES` / `ALL_SETS` / `core::binding::table::Table` 的测试文件（17 个 `#[test]`），用 `std::ptr::eq` 核对声明身份与"一个集 ↔ 一张表"。
- **不能整体塞进 `resident`**：`resident` 现在不知道任何 `passes` 里的 `*_PIPELINE`/`*_SET_DESC` 常量名；放进去立刻形成 `resident` ↔ `passes` 双向依赖，违反 §2.1 单向无环，也让 `passes/mod.rs` 的"只依赖 core 和 resident"失效。故另立与之平级的 `render/registry/`。

### 1.5 与 11.1、11.2、11.3 的关系

- 与 **11.1（`FrameRings` / `ResidentBuffer` 分类，已收官）** 正交：11.1 改字段**类型**（取值在 `core/device/memory/`），本段改**文件居住位置**，不重叠。本段把 `slot_allocator`/`sampler` 搬进 `core` 之后，"resident"一词在 `core` 里指"单份常驻"（数据库含义），与 `render::resident` 目录名不再重合，这是 11.1 遗留的命名歧义，本段正文与注释不改写。
- 与 **11.2（注释版本号清理，✅ 2026-12-04 收官）**：11.2 已完成对这批 `.rs` 注释的清理，本段搬移时模块文档随类型整块搬走，可直接沿用其现役文本，不再有并行冲突。
- 与 **11.3（一类型一文件，✅ 2026-12-04 收官）**：11.3 的 B 片 = `render/resident/**` + `render/stats/**` + `render/frame/**`，与本段目标文件重叠（`surface_cache.rs`、`pool.rs`、`light_store.rs`）。11.3 已收官，本段在其结果之上按现役新路径归位即可（D5）。

## 2. 范围与边界

做：

1. **工具下沉 `core/device`**：`resident/slot_allocator.rs` → `core/device/slot_allocator.rs`（与 `device/memory/*` 同层：槽位账本是"谁写哪一行"的记账，不碰 Vulkan）；`resident/sampler.rs` → `core/device/sampler.rs`（设备级对象创建：`SamplerKey`/`create_sampler`/`anisotropy_settings`，与 `swapchain`/`readback` 同为设备服务）。改 6 个 import 点：`resident/tables/bindless_texture_table.rs`、`resident/tables/instance_table.rs`、`resident/tables/light_store.rs`（`SlotAllocator`），`passes/gbuffer/gbuffer_targets.rs`、`passes/post/bloom.rs`、`passes/post/smaa.rs`（`sampler`）；`render/mod.rs` 的重出口（`sampler_key`/`SamplerKey`）路径跟着改。改 `core/device/mod.rs` 的 `mod` 声明与目录表一行。
2. **转换工具下沉 `core/asset`**：`assets/image_spec.rs` → `core/asset/image_spec.rs`、`assets/mesh_convert.rs` → `core/asset/mesh_convert.rs`，新增 `core/asset/mod.rs` 说明"bevy 资产 → 渲染器规格与 staging 字节的纯转换"；`core/mod.rs` 加 `pub(super) mod asset;` 与目录表一行。改引用点：`assets/images.rs`、`assets/pool.rs`、`passes/visibility/hiz.rs`（`full_mip_chain`）、`passes/post/smaa.rs`、`resident/tables/bindless_texture_table.rs`；`render/mod.rs` 重出口路径跟着改。
3. **GI 表回功能模块**：`resident/tables/surface_cache.rs` → `passes/gi/table.rs`（`GI_SET_DESC`、容量常量、`SurfaceCacheUniformsData`、`pack_surface_cache_uniforms`、`SurfaceCacheTable` 整块搬走）。`passes/gi/mod.rs` 加 `pub(crate) mod table;`、改第 14 行模块说明（"常驻表与 GI UBO 在 `table.rs`"）与 `use …::surface_cache::GI_SET_DESC` → `…::gi::table::GI_SET_DESC`；`registry`（原 `layout_registry.rs`/`layout_contract_tests.rs`）与 `render/mod.rs`（第 222-223 行 `surface_cache` 重出口）的引用跟着改；`resident/tables/mod.rs` 删掉 `surface_cache` 那条 `mod`。
4. **资产上传业务搬进 `driver`**：`assets/bcn.rs` → `driver/assets/bcn.rs`、`assets/bcn_cache.rs` → `driver/assets/bcn_cache.rs`，新增 `driver/assets/mod.rs`（文档写"资产上传的业务侧：BCn 烘焙与磁盘缓存，服务 `upload` 的贴图腿"），`driver/mod.rs` 加 `pub(in crate::driver) mod assets;` 与模块表一行。**可见性收窄**：`TextureRole` / `BakedBcn` / `BakeError` / `BAKE_VERSION` / `bake` / `has_alpha` / `cache_key` / `BcnCache` 的 `pub` → `pub(in crate::driver)`（`load`/`store`/`open`/`Default` 等关联方法随之收窄到同一可见性）。`render/mod.rs` 删除 `bake`/`BakedBcn`/`BakeError`/`TextureRole`/`has_alpha`/`cache_key`/`BcnCache` 七项重出口（第 63-64 行）；`driver/upload/prepare.rs` 的 `use crate::render::{…}` 拆出 bcn 相关项改 `use crate::driver::assets::{…}`（`image_spec`/`image_spec`/`ConvertedMesh`/`ImageSpec`/`convert_mesh` 仍从 `crate::render` 取）。
   - **可见性边界（订正旧稿错误）**：`ImageSpec` / `ImageSpecError` / `image_spec` / `ConvertedMesh` / `MeshConvertError` / `convert_mesh` 被 `driver/upload/{batch,prepare}.rs` 与 `overlay/framework/paint.rs` 消费，**必须保持 `pub`**（经 `render/mod.rs` 的 `pub use` 重出口），**不是** `pub(in crate::render)`。只有 `VERTEX_STRIDE`（仅 `render` 内部用）与 `full_mip_chain`（`render` 内 `hiz` + `driver` 侧 `bcn`/`bcn_cache` 用）收 `pub(crate)`，并在 `render/mod.rs` 补 `pub(crate) use` 重出口（`bcn` 搬到 `driver` 后不能再走 `render::core` 私有路径）。
5. **两个登记清单文件归位**：`render/layout_registry.rs` → `render/registry/mod.rs`（内容原样，补 `#[cfg(test)] mod tests;`），`render/layout_contract_tests.rs` → `render/registry/tests.rs`。登记处与 `passes`/`resident` 平级，依赖方向仍是"登记处 → 各模块"。`render/mod.rs` 重出口（第 38 行 `ALL_PIPELINES`/`ALL_SETS`）改指 `registry`，`remote/census/layout_contract.rs` 一行不用改。
6. **让"工具 / 通用常驻 / 业务"在目录上直接可读**：新增 `core/asset/mod.rs`、`driver/assets/mod.rs`；改写 `resident/mod.rs` 与 `resident/assets/mod.rs`/`tables/mod.rs` 的模块表（`assets` 内只列 `images`/`pool`），`core/mod.rs` 的目录表加 `asset` 一行，`driver/mod.rs` 的子模块表加 `assets` 一行；订正 `render/mod.rs` 头注"分五个目录"（现役实为 `core`/`frame`/`passes`/`ray_tracing`/`resident`/`stats` 六个，本段加 `registry` 后为七个，并补 `ray_tracing` 与 `registry` 两行说明）。这些是**文档改动**，属"放宽"后的允许范围。
7. 每个小步立即 `cargo check -p ash_renderer --all-targets`，把"工具在 `core`、GI 表在 `passes/gi`、业务在上传链、路径全绿"作为即时门槛。

不做：

- **不改类型名、字段名/类型/顺序、方法体、`impl` 块内容、`static` 声明本体、派生宏集合、错误文案与日志文案**——包括 `SlotAllocator`、`SamplerKey`、`SurfaceCacheTable` 与 40 余个 `GI_*`/`RING_*`/`COUNTER_*` 常量、`MeshPool` 的分配/扩容逻辑。
- **不改注释文本**（那是 11.2 的口径，已收官）；搬移时模块文档随类型整块搬走，只允许改"路径本身失效"的文档链接与新增 `mod.rs` 的模块说明，并在施工记录里逐条列出。
- **不搬 `instance_table.rs`**：1021 行通用常驻表，留 `resident/tables/`；旧稿目标树曾漏列它，已订正。
- **不搬 `render/ray_tracing`**（求交器注册表 BLAS/TLAS）：它是与 `passes`/`resident` 平级的兄弟模块，只在 `render/mod.rs` 目录表补一行说明。
- **不把 `bcn` 的烘焙算法或 `BcnCache` 的文件格式改写成通用能力**：它只服务本渲染器的贴图上传，不做成 `common` 下的通用压缩库。
- **不改 WGSL、UBO/记录布局、BRP 方法名与参数语义**；BRP `ash_renderer/layout_contract` 输出必须逐字段一致。
- **不做 `LightStore` 合成进 `LightClusterTable`**：归 11.5，见 §6-D1。
- **不把 `SlotAllocator`/采样器并进 `core/device/memory/`**：它们不是 buffer，是槽位账与采样器对象，放 `memory/` 会让"memory 包 = 内存契约与 buffer"的边界失真。
- **不引入新依赖**（`texpresso` / `texture-compressor` 原样搬到 `driver` 侧使用，`Cargo.toml` 不动）。

## 3. 任务拆解

### 11.4.1 口径定稿与依赖图核实

主 Agent 独立完成：

1. 重扫引用点，与 §1.2～§1.4 的实测数核对，把差异写进记录：
   `grep -rn "resident::\(sampler\|slot_allocator\|tables::surface_cache\|assets::\(bcn\|bcn_cache\|image_spec\|mesh_convert\)\)" ash_renderer/src --include=*.rs`。
2. 复核新路径（§6-D2、§6-D3）与 `core/asset`、`driver/assets` 两个 `mod.rs` 的模块说明文本（D2/D2' 已定，只复核）。
3. 记录基线：`cargo test -p ash_renderer --lib` 通过数、`cargo clippy -p ash_renderer --all-targets` 告警数，以及 BRP `ash_renderer/layout_contract` 的完整 JSON（判定线 4 的对照基线；静态清单 57 管线 / 33 set）。

### 11.4.2 工具下沉 `core/device`（sampler / slot_allocator）

- `git mv` 两个文件，改 `core/device/mod.rs` 的 `mod` 声明与 `render/mod.rs` 重出口，改 §2 做 1 列出的 6 个 import 点。
- 改 `passes`/`tables`/`assets` 里指向旧路径的模块文档链接。
- 即时门槛：`cargo check -p ash_renderer --all-targets` 通过；`cargo test -p ash_renderer --lib slot_allocator` 通过（自带单测）。

### 11.4.3 转换工具下沉 `core/asset`

- 新建 `core/asset/mod.rs`，`git mv` `image_spec.rs` 与 `mesh_convert.rs` 进去；`core/mod.rs` 加 `pub(super) mod asset;` 与目录表一行。
- 改 §2 做 2 列的引用点；`render/mod.rs` 重出口指向 `core::asset::*`，`VERTEX_STRIDE`/`full_mip_chain` 收 `pub(crate)` 并补 `pub(crate) use`。
- 即时门槛：`cargo check -p ash_renderer --all-targets` 通过；`cargo test -p ash_renderer --lib image_spec`（`full_mip_chain` 的断言）通过。

### 11.4.4 GI 表回 `passes/gi`

- `git mv resident/tables/surface_cache.rs passes/gi/table.rs`，改 `passes/gi/mod.rs` 的 `mod` 声明（`pub(crate) mod table;`）与第 14 行说明；`render/mod.rs` 的导出清单逐项照抄（含 `COUNTER_*` 全部常量）。
- 改 `registry/mod.rs`（原 `layout_registry.rs`）的 `GI_SET_DESC` 引用与 `registry/tests.rs`（原 `layout_contract_tests.rs`）的 `SurfaceCacheTable` 引用；`resident/tables/mod.rs` 删 `surface_cache` 那条 `mod`。
- 即时门槛：`cargo check -p ash_renderer --all-targets` 与 `cargo test -p ash_renderer --lib layout` 通过；`driver/lifecycle.rs`、`driver/render_loop/prepare/gi.rs`、`remote/features/gi.rs` 一行不改。

### 11.4.5 资产上传业务搬进 `driver/assets` 并收窄可见性

- 新建 `driver/assets/mod.rs`，`git mv` `bcn.rs` 与 `bcn_cache.rs` 进去（`bcn_cache.rs` 末尾 `mod tests` 里 `use crate::render::resident::assets::bcn;` 改为 `super::bcn`）。
- 可见性收窄：逐项把 `pub` 改成 `pub(in crate::driver)`（`driver/assets` 内的项只服务 `upload`）；`TextureRole::target_format` 等关联方法随之收窄。`ImageSpec`/`ConvertedMesh`/`convert_mesh` 等保持 `pub`（§2 做 4 的可见性边界）。
- `driver/upload/prepare.rs`：把 `bake`/`BakedBcn`/`BakeError`/`TextureRole`/`has_alpha`/`cache_key`/`BcnCache` 从 `use crate::render::{…}` 里移出，改为 `use crate::driver::assets::{…}`；`scan.rs`/`mod.rs` 同步。
- `render/mod.rs`：删掉七项 `bcn` 重出口；`resident/assets/mod.rs` 删掉两条 `mod`，`resident/mod.rs` 的模块表改写。
- 即时门槛：`cargo check -p ash_renderer --all-targets` 通过；`cargo test -p ash_renderer --lib bcn`（烘焙 + 缓存往返与损坏恢复）通过；`grep -rn "render::resident::assets::bcn" ash_renderer/src` 为空。

### 11.4.6 登记清单归位 `registry`

- `git mv render/layout_registry.rs render/registry/mod.rs`；`git mv render/layout_contract_tests.rs render/registry/tests.rs`，`registry/mod.rs` 末尾加 `#[cfg(test)] mod tests;`。
- `render/mod.rs`：`mod layout_registry;` + `#[cfg(test)] mod layout_contract_tests;` → `mod registry;`，重出口改指 `registry`；头注目录表补 `registry`、`ray_tracing` 两行并把"五个目录"改为现役数量。
- 改三处模块文档里的旧路径引用：`remote/census/layout_contract.rs`、`core/binding/table.rs`、`resident/tables/mod.rs`（以现役文本为准）。
- 即时门槛：`cargo test -p ash_renderer --lib` 全过（`registry/tests.rs` 里 17 个契约测试全部运行）。

### 11.4.7 判定线核销与状态同步

- 跑 §4 全部判定线，逐条记录数值与命令输出。
- 施工记录：`11.4.1-口径与依赖图.md`、`11.4.2-工具下沉core.md`、`11.4.3-转换工具下沉.md`、`11.4.4-GI表归位.md`、`11.4.5-资产上传业务搬入driver.md`、`11.4.6-登记清单归位.md`、`11.4.7-判定线核销.md`（可按实际合并，但判定线数据单独成篇）。
- 三处状态同步（计划头 / 段 README / 路线图）。

## 4. 判定线草案

1. `cargo check -p ash_renderer --all-targets` 零 error；`cargo test -p ash_renderer --lib` 全过，通过数不低于施工前基线（基线实数记录在 11.4.1）。
2. `cargo clippy -p ash_renderer --all-targets` 零新增 warning（基线一并记录）。
3. **依赖分层成立**：
   - `grep -rn "resident::\(sampler\|slot_allocator\|tables::surface_cache\|assets::\(bcn\|bcn_cache\|image_spec\|mesh_convert\)\)" ash_renderer/src` 为空；
   - `core` 下的文件不含 `render::passes`、`render::resident`、`driver` 任一路径引用：`grep -rn "render::\(passes\|resident\)\|crate::driver" ash_renderer/src/render/core` 为空；
   - `render` 下的文件不含 `crate::driver` 引用（即 `bcn` 已彻底离开 `render`）：`grep -rn "crate::driver" ash_renderer/src/render` 为空；
   - `texpresso` / `texture-compressor` 只在 `driver/assets/**` 被引用：`grep -rln "texpresso\|texture_compressor" ash_renderer/src` 只列出 `driver/assets`。
4. **BRP 契约不变**：BRP `ash_renderer/layout_contract` 输出与 11.4.1 基线 JSON 逐字段一致（`sets` 33 条、`pipelines` 57 条，`name` 集合相同）；`registry/tests.rs` 的 17 个契约测试全过。
5. **只搬 + 有限改动的 diff 口径**：每个新增/删除文件对都是成对的 `git mv`；被搬文件的内容 diff 只含路径类改动（`use`、模块文档链接、`mod` 声明、可见性关键字）与 §2 列出的 `pub(in …)`/`pub(crate)` 收窄，`SurfaceCacheTable`/`SlotAllocator`/`SamplerKey`/`MeshPool`/`bake` 的函数体 `git diff` 为空；`git status` 只出现 `ash_renderer/**/*.rs` 与本期文档（`Cargo.toml` 不应出现）。
6. **零行为变化**：不改 WGSL、UBO/记录布局、数据布局、BRP 方法名与参数语义；帧录制顺序与 pass 集合不变；BCn 缓存文件格式（`MAGIC`/`HEADER_LEN`/`BAKE_VERSION`）逐字节不变，旧缓存仍可命中。
7. **运行对照**：本段不进二进制行为变化，运行期读数不适用；如实说明未测并给出原因（不把"没跑"写成"跑过"）。加分项：跑一次 `--size 50` 加载，核对 `frame_stats` 与施工前一致、`bcn_count` 不变。

## 5. 测试方案

- 编译与静态检查：判定线 1～2，每小步一次。
- 结构性核对：判定线 3、5（grep 四组 + `git diff` 逐文件 + `git status` 文件范围）。
- 契约核对：判定线 4（`registry/tests.rs` 17 个测试 + BRP JSON 对照）；判定线 6 的缓存格式核对（`bcn/bcn_cache` 测试内的 `cache_round_trip`/损坏恢复）。
- 质量抽验：主 Agent 读改动后的 `render/core/`、`render/resident/mod.rs`、`driver/assets/mod.rs`、`render/registry/mod.rs`、`render/mod.rs` 头注，核对各 `mod.rs` 的模块表与依赖说明是否仍成立。
- **不跑运行期对照**：本段改的是文件归属与可见性，无可见行为变化；如实说明未测并给出原因。

## 6. 待决与已定

已定：

- 规则正本 = 《代码生成规范》§2.1，不另立规则（§1.1）。
- 工具沉降 `core/device`、GI 表回 `passes/gi`、转换工具进 `core/asset`、资产上传业务搬 `driver/assets`、登记清单进 `render/registry/`（§2 做 1～5）。
- **D3 已闭**（原"`resident/assets` 是否另立"）：本段一并做，口径见 §2 做 2、做 4 与 §4 判定线 3。
- **放宽"只搬不改"（2026-12-04 用户裁定）**：允许可见性收窄（§2 做 4）、允许改写 `mod.rs` 模块说明、允许调整 `render/mod.rs` 重出口集合；仍禁止改类型名/字段/方法体/文案。
- **D1**（`LightStore` 合成进 `LightClusterTable`）：本段不接管，归 11.5；11.3 计划 §6-D0 的"另立一段（11.4）"已改指 11.5。
- **D2**（工具新路径）：`core/device/slot_allocator.rs` + `core/device/sampler.rs`（与 `swapchain`/`readback`/`transfer` 平级）。已定。
- **D2'**（转换工具新路径）：`core/asset/`（按"资产 → 渲染器"输入侧语义命名，与 `core/target`（输出侧附件）对称）。已定。
- **D4**（与 11.2 的时序）：11.2 已于 2026-12-04 收官，冲突解除，无需并行规避。已闭。
- **D5**（与 11.3 的时序）：11.3 已于 2026-12-04 收官；本段在其结果之上按现役新路径归位。已闭。
- **D6**（`passes/gi/table.rs` 的 `mod` 声明）：`passes/gi/mod.rs` 加 `pub(crate) mod table;`，`GI_SET_DESC` 的 `pub(crate) static` 可见性保持原样。已定。
- **D7**（可见性收窄边界）：`bcn` 侧 `TextureRole`/`BakedBcn`/`BakeError`/`BAKE_VERSION`/`bake`/`has_alpha`/`cache_key`/`BcnCache` → `pub(in crate::driver)`；`VERTEX_STRIDE`、`full_mip_chain` → `pub(crate)`（补 `render/mod.rs` 重出口）；`ImageSpec`/`ConvertedMesh`/`convert_mesh` 等被 `driver/upload` 与 `overlay` 消费的项保持 `pub`。原则是"只保留真实使用者所在层级所需的可见性"。已定。

待决（开工时钉明）：

- 无阻塞性待决；11.4.1 只对上述已定项做现役复核，若现役代码与记录不符，以代码为准并在记录中订正。
