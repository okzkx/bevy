# 施工计划：GPUBuffer 封装（11.1）

**状态：✅ 收官（2026-12-03）**——判定线①～④、⑥、⑦全过；⑤运行对照未测（运行中开发实例占用 `target/debug/ash_renderer.exe`），记录见 [11.1.3 判定线核销](11.1.3-判定线核销.md)；任务面板见 [段 README](README.md)。

2026-12-03 用户增补立案。本计划是本段唯一施工依据；实现细节回写段 README 与施工记录，不回写本文件。文中"属实"标注的现状均于 2026-12-03 对 `ash_renderer` 工作树核实，读代码以现役版本为准。

## 一句话说明

把 `GpuBuffer` 按物理份数分成"每帧 N 份环"（`FrameRings`）与"单份常驻"（`ResidentBuffer`）两个可辨识类型，让"看到类型就知道这块 buffer 有几份"成立；本段不封装 descriptor set、不把写入协议与 fence 纪律编码进类型、不改任何渲染结果。

## 1. 背景与已核实事实

### 1.1 问题

全库分布着 41 处 `Vec<GpuBuffer>` 与 24 处单份 `GpuBuffer` 字段，类型完全相同，字段名不足以稳定区分"这块 buffer 有几份、写之前该等哪一槽的 fence"。读代码时只能逐个回看构造点与 `build_sets`。

### 1.2 为什么只封装物理份数

更新策略是两个正交维度，一个类型只能标其中一个：

- 物理份数：1 份 / `MAX_FRAMES_IN_FLIGHT` = 2 份；
- 写入协议：每帧全量 / 脏行增量 / GPU 原子环形分配。

证据（属实）：

- `LightTable { rings: Vec<GpuBuffer>, ledger: LightLedger }`（`light_table.rs:75-80`）——物理是 N 份，写法是脏行增量 `write_dirty(frame)`（`light_table.rs:164-176`），两个维度不同。
- `SurfaceCacheTables` 同一结构体内并存单份与 N 份：`cell_patch`/`cell_marks`/`patch_*`/`ring` 单份，`ubos`/`counters`/`gi_lights`/`light_samples`/`emissive_triangles`/`bounce_requests` 为 `Vec<GpuBuffer>`（`surface_cache.rs:396-424`）。
- `cell_patch` 与 `ring` 同为单份，但前者宿主初始化一次、后者由 shader 的 `atomicAdd(&ring[1], …)` 环形分配（`defrag.wgsl:112`、`bounce_alloc.wgsl:88`）——单份内部还有两个子类，因此类型只能标"单份"，不能标"方式一协议"。

### 1.3 为什么不把 descriptor set 一起封装

`vk::DescriptorSet` 归 descriptor pool 所有，且每帧一套、被多个 buffer 共享绑定：

- `build_sets` 一次分配 `MAX_FRAMES_IN_FLIGHT` 套 set（`surface_cache.rs:600-627`）；`binding 0-7` 绑单份 buffer、`binding 8-13` 绑 `[frame]` buffer（`surface_cache.rs:628-650`）。
- `instance_table.rs:563-566` 把单份 `object_buffer` 与 10 个 ring 绑进同一套 `INSTANCE_SET_DESC`。
- `light_table.rs` 不含任何 set，只交出 `ring_buffer(slot) -> vk::Buffer`（`light_table.rs:134`），由 cluster 侧绑定。

结论：set 的份数由 set 内最活跃的 binding 决定，不由单块 buffer 决定；任何 buffer 类型都不应持有 set（否则重复销毁）。本段不产出 `{ buffer, set }` 类型。

### 1.4 替换清单

帧槽环，39 处字段 / 11 个文件：

| 文件 | 字段 |
|---|---|
| `passes/lighting/cluster.rs` | `uniforms` `lists` `counts` |
| `passes/post/bloom.rs` | `ubos` |
| `passes/post/color_scope.rs` | `bins` |
| `passes/post/exposure.rs` | `params` `measures` `states` |
| `passes/post/smaa.rs` | `infos` |
| `passes/ray_tracing/mod.rs` | `stats` |
| `passes/shadow/shadow_map.rs` | `ubos` `marks` `commands` `mask_commands` `counts` `counts_readback` |
| `passes/transparent/transparent_targets.rs` | `index_lists` `keys` `commands` `counts` |
| `resident/tables/frame_uniform_table.rs` | `ubos` |
| `resident/tables/instance_table.rs` | `model_rings` `material_rings` `mark_rings` `occ_mark_rings` `presence_rings` `command_rings` `lod_table_rings` `lod_level_rings` `gap_mark_rings` `blas_address_rings` `tlas_instance_rings` |
| `resident/tables/light_table.rs` | `rings` |
| `resident/tables/surface_cache.rs` | `ubos` `counters` `gi_lights` `light_samples` `emissive_triangles` `bounce_requests` |

单份常驻，11 处字段 / 2 个文件：

| 文件 | 字段 |
|---|---|
| `resident/tables/instance_table.rs` | `object_buffer` |
| `resident/tables/surface_cache.rs` | `cell_patch` `cell_marks` `patch_geometry` `patch_irradiance0` `patch_irradiance1` `filtered_irradiance0` `filtered_irradiance1` `patch_statistics` `patch_cell` `ring` |

不替换（保持裸 `GpuBuffer`）：

- `ray_tracing/blas.rs:58 scratch_graveyard`：动态 push/clear 的 scratch 回收列表，不是帧槽环，长度不固定。
- `instance_table.rs:411`：局部闭包返回类型，随替换一并删除。
- `ibl/environment.rs`、`post/exposure.rs` 的 `neutral`、`overlay/ui_vertex_ring.rs`、`ray_tracing/blas.rs`/`tlas.rs` 的 `storage`/`scratch`：一次性或中间产物，不属常驻表分类。

## 2. 范围与边界

做：

- 新增 `FrameRings`：内部 `Vec<GpuBuffer>`，固定 `MAX_FRAMES_IN_FLIGHT` 份；提供 `new` / `with_families` / `slot` / `slot_mut` / `raw`；`Deref`/`DerefMut` 到 `[GpuBuffer]`。
- 新增 `ResidentBuffer`：`#[repr(transparent)]` 包一个 `GpuBuffer`；提供 `create`；`Deref`/`DerefMut` 到 `GpuBuffer`。
- 替换 §1.4 清单的字段声明与构造处。

不做：

- 不封装 `vk::DescriptorSet`（§1.3）。
- 不表达写入协议与 fence 纪律；`ResidentBuffer` 文档须写明"只标单份，宿主驱动与 GPU 驱动两种都在用"。
- 不改 `BufferRole`、`MemoryContract`、`GpuBuffer` 自身行为。
- 不改 WGSL、UBO/记录布局、BRP 方法名与参数、任何 `*Settings`。
- 不引入新依赖；不删既有 accessor，签名保持 `-> &mut GpuBuffer`（靠 Deref 强制转换）。

## 3. 任务拆解

### 11.1.1 FrameRings

1. 新建 `ash_renderer/src/render/core/device/memory/rings.rs`：

```rust
//! 固定 `MAX_FRAMES_IN_FLIGHT` 份的帧槽 buffer 环：只表达物理份数，
//! 不表达写入协议——写某一槽前等哪一槽的 fence 仍由调用方负责。

use ash::{vk, Device};

use super::buffer::GpuBuffer;
use super::contract::MemoryContract;
use super::role::BufferRole;
use crate::common::error::Result;
use crate::render::MAX_FRAMES_IN_FLIGHT;

pub struct FrameRings {
    buffers: Vec<GpuBuffer>,
}

impl FrameRings {
    pub fn new(
        device: &Device,
        contract: &MemoryContract,
        bytes: u64,
        role: BufferRole,
    ) -> Result<Self> {
        Self::with_families(device, contract, bytes, role, &[])
    }

    pub fn with_families(
        device: &Device,
        contract: &MemoryContract,
        bytes: u64,
        role: BufferRole,
        sharing_families: &[u32],
    ) -> Result<Self> {
        let buffers = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| GpuBuffer::create_with_families(device, contract, bytes, role, sharing_families))
            .collect::<Result<_>>()?;
        Ok(Self { buffers })
    }

    pub fn slot(&self, frame: usize) -> &GpuBuffer {
        &self.buffers[frame % self.buffers.len()]
    }

    pub fn slot_mut(&mut self, frame: usize) -> &mut GpuBuffer {
        &mut self.buffers[frame % self.buffers.len()]
    }

    pub fn raw(&self, frame: usize) -> vk::Buffer {
        self.slot(frame).buffer()
    }
}

impl std::ops::Deref for FrameRings {
    type Target = [GpuBuffer];
    fn deref(&self) -> &Self::Target {
        &self.buffers
    }
}

impl std::ops::DerefMut for FrameRings {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buffers
    }
}
```

2. `memory/mod.rs` 加 `pub(in crate::render) mod rings;`。
3. 逐文件替换字段声明 `Vec<GpuBuffer>` → `FrameRings` 与构造处：

- 单行构造（`light_table.rs:89-91`、`instance_table.rs:412-415`）→ `FrameRings::new(...)`；
- `Vec::with_capacity` + `push` 循环（`surface_cache.rs:510-556`、`frame_uniform_table.rs:243-246`、`cluster.rs:281-300`、`exposure.rs:276-310`、`shadow_map.rs:164-198` 等）→ 先 `FrameRings::new`，再 `for buf in rings.iter_mut() { buf.write(...)? }` 保留初始化写入；
- 构造后按索引回写（如 cluster 的 `slots.push([self.uniforms[slot].buffer(), …])`）保持原样，索引经 `Deref` 生效。

### 11.1.2 ResidentBuffer

1. 在 `memory/buffer.rs` 追加：

```rust
/// 单份常驻表：宿主或 GPU 以整表为单位更新，不存在每帧物理副本。
/// 只标注物理份数，不承诺写入协议与归还纪律（宿主增量写与 GPU 原子写都在用）。
#[repr(transparent)]
pub struct ResidentBuffer(GpuBuffer);

impl ResidentBuffer {
    pub fn create(
        device: &Device,
        contract: &MemoryContract,
        size: u64,
        role: BufferRole,
    ) -> Result<Self> {
        GpuBuffer::create(device, contract, size, role).map(Self)
    }
}

impl std::ops::Deref for ResidentBuffer {
    type Target = GpuBuffer;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ResidentBuffer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
```

2. 替换 §1.4 单份清单的字段声明与 `GpuBuffer::create(...)` 构造处为 `ResidentBuffer::create(...)`。
3. accessor 返回 `&mut GpuBuffer`：`&mut self.cell_patch` 经 deref 强制转换；编译不过时改 `&mut *self.cell_patch`。

### 11.1.3 验收与收尾

- 跑 §4 判定线；写施工记录 `11.1.1-FrameRings.md`、`11.1.2-ResidentBuffer.md`、`11.1.3-判定线核销.md`。
- 写功能流程导读 `11.1-类型分类流程导读.md`（新类型分工、替换前后读代码差异、典型 accessor 走读、文末附按文件的改动解析）。
- 三处状态同步（计划头 / 段 README / 路线图）。

## 4. 判定线草案

1. `cargo check -p ash_renderer` 通过（零 error）。
2. `cargo test -p ash_renderer --lib` 全过，通过数不低于施工前基线（施工前记录实数）。
3. `cargo clippy -p ash_renderer --all-targets` 零新增 warning（施工前基线一并记录）。
4. 字段分类落地：`grep -rn "Vec<GpuBuffer>" ash_renderer/src` 只剩动态容器（`blas.rs scratch_graveyard`）与函数边界，无帧槽环字段残留；单份常驻 11 处为 `ResidentBuffer`。
5. 零行为变化：默认场景帧循环稳定，`gi_stats` 与 perf 读数与施工前同量级（不要求逐位相等，需说明无结构性变化来源）。
6. 无新依赖、不改 WGSL/UBO 布局/BRP 契约（`git diff --stat` 核对文件范围）。
7. 两类型文档注释写明"只标物理份数、不承诺写入协议与 fence 纪律"。

## 5. 测试方案

- 编译与静态检查：判定线 1～3。
- 结构性核对：判定线 4、6（grep + `git diff --stat`）。
- 运行验证：启动默认场景跑若干帧，读 `gi_stats` 与 perf 打点，与施工前同场景读数对照（判定线 5）；不需要 BRP 注入。
- 不做画面像素比对：本段零行为变化，不引入渲染改动。

## 6. 待决与已定

已定：

- 只封装物理份数，不封装 set（§1.3）。
- 不把写入协议编码进类型（§1.2）。
- `blas.rs scratch_graveyard` 不替换（§1.4）。

待决（施工时钉明）：

- `ResidentBuffer` 是否加 `#[must_use]`：默认不加，与 `GpuBuffer` 保持一致。
- `FrameRings::slot` 用 `% len` 还是断言 `frame < len`：默认 `% len`（与 `light_table.rs:135` 现行一致）并在文档注明；若发现直取 `[frame]` 的调用点依赖越界 panic，改为断言。
