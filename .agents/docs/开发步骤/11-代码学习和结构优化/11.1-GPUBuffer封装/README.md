# 11.1 GPUBuffer 封装（任务面板）

> 2026-12-03 开工、同日收官。施工依据：[施工计划：GPUBuffer 封装](施工计划：GPUBuffer封装.md)（2026-12-03 立案）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把 `GpuBuffer` 按物理份数分成"每帧 N 份环"（`FrameRings`）与"单份常驻"（`ResidentBuffer`）两个可辨识类型，替换 39 处帧槽环字段与 11 处单份常驻字段，调用点靠 `Deref` 零改动；本段不封装 descriptor set、不表达写入协议与 fence 纪律、不改任何渲染结果。

**状态：✅ 收官（2026-12-03）**——`cargo check` 零 error、`cargo test -p ash_renderer --lib` 173 项全过（与施工前基线同数）、`cargo clippy -p ash_renderer --all-targets` 零告警；`grep "Vec<GpuBuffer>"` 只剩 `frame_rings.rs` 内部存储与 `blas.rs scratch_graveyard`；单份 11 处全部为 `ResidentBuffer`；`git diff --stat` 只动 `ash_renderer/src/render/**`，无 WGSL/UBO/BRP 改动。**判定线⑤运行对照未测**：开发实例正占用 `target/debug/ash_renderer.exe`，无法编译替换，详见 [11.1.3 判定线核销](11.1.3-判定线核销.md)。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.1.1 | `FrameRings`：新文件 + 39 处帧槽环字段替换 + 构造处收敛 | [11.1.1-FrameRings](11.1.1-FrameRings.md) |
| 11.1.2 | `ResidentBuffer`：独立文件 `resident_buffer.rs` + 11 处单份字段替换 | [11.1.2-ResidentBuffer](11.1.2-ResidentBuffer.md) |
| 11.1.3 | 判定线核销与状态同步 | [11.1.3-判定线核销](11.1.3-判定线核销.md) |

功能流程走读：[11.1 类型分类流程导读](11.1-类型分类流程导读.md)（为什么只有两类、读代码的位置变了什么、典型 accessor 走读、按文件的改动解析）。

## 判定线结果（2026-12-03）

| # | 判定 | 结果 | 证据 |
|---|---|---|---|
| ① | `cargo check -p ash_renderer` 零 error | ✅ | `Finished dev profile` |
| ② | lib 测试全过、不低于基线 173 | ✅ | `173 passed; 0 failed` |
| ③ | clippy 零新增 warning（基线零） | ✅ | `Finished`，无 warning 输出 |
| ④ | 帧槽环字段无残留；单份 11 处为 `ResidentBuffer` | ✅ | `grep "Vec<GpuBuffer>"` 仅 `frame_rings.rs:17` 与 `blas.rs:58`（计划内不替换）；`ResidentBuffer` 11 处字段 |
| ⑤ | 零行为变化：运行期 `gi_stats` / perf 同量级 | ⬜ 未测 | 运行中实例占用 `target/debug/ash_renderer.exe`（os error 5），无法编译替换；已记录施工前读数（`gi_ms ≈ 1.97`、`patches 3008`、`memory 43,713,296 B`）作为对照基线 |
| ⑥ | 无新依赖、不改 WGSL/UBO/BRP | ✅ | `git status` 仅 14 个 `.rs` + 1 个新 `.rs`，无 shader/Cargo/BRP 文件 |
| ⑦ | 两类型文档注释写明"只标物理份数、不承诺写入协议" | ✅ | `frame_rings.rs` 头注、`ResidentBuffer` 文档注释 |

## 关键裁决与偏差（相对计划）

1. **`ResidentBuffer` 多加 `with_families`**（计划只写 `create`）：`instance_table.object_buffer` 原用 `GpuBuffer::create_with_families`（需 CONCURRENT 共享），只留 `create` 会退化语义，故补一个同参数直通。
2. **shadow 的 `commands` / `mask_commands` 用 `Vec<FrameRings>` 而非单个 `FrameRings`**：计划 §1.4 按普通帧槽环列出，实际是 `SHADOW_CASCADES × MAX_FRAMES_IN_FLIGHT` 份，外层按 cascade 分组，内层才是帧槽。
3. **`blas_address_rings` / `tlas_instance_rings` 用 `Option<FrameRings>`**：关闭 ray tracing 时原为 `Vec::new()`（零份），`FrameRings` 固定份数无法表达"零份"，用 `None` 保持；`create_descriptor_objects` 签名随之接收 `Option<&FrameRings>`。
4. **三处构造被结构性重排**（不是纯字段替换）：`cluster` 的 `new`/`rebuild` 共用 `create_resources`、`ray_tracing` 拆出 `build_images`、`shadow` 的 `new` 先建局部再 `build_descriptors`。原因都是"建 buffer 失败时要能 `?` 提前返回，而 buffer 又要由 `Self` 拥有"，只能把创建挪到结构体字面量之前。
5. **`FrameRings` 无 `clear()`**：原 `Vec` 字段在 rebuild 里的 `clear()` 改为整字段赋值（旧值 Drop 回收）或只清 descriptor set（`release_sets`）。
6. **`slot` 用 `% len`**（计划待决项取默认）：与 `light_table` 现行一致，帧号不必先取模。
7. **新文件定为 `memory/frame_rings.rs`**（计划写 `rings.rs`）：按 Rust 模块命名规范用 `snake_case` 对齐类型名 `FrameRings`（一度用无下划线的 `framerings.rs`，复核规范后改为 `frame_rings.rs`），模块声明为 `mod frame_rings;`，12 处 import 随之改路径。
8. **`ResidentBuffer` 拆成独立文件、`buffer.rs` 改名 `gpu_buffer.rs`**：按同一规范用 `snake_case` 对齐类型名（`gpubuffer.rs`/`residentbuffer.rs` → `gpu_buffer.rs`/`resident_buffer.rs`），`ResidentBuffer` 从 `buffer.rs` 尾部拆到 `resident_buffer.rs`，原文件（只剩 `GpuBuffer`）改名 `gpu_buffer.rs`；`mod.rs` 声明与 13 处 import 路径随之更新（`memory::buffer::` → `memory::gpu_buffer::`，`ResidentBuffer` 走 `memory::resident_buffer::`）。

## 顺延与遗留

- **判定线⑤待补**：用户关闭当前开发实例后，重编译并跑默认场景，读 `gi_stats` / perf 与上表基线对照即可；本段为纯类型替换，`gi_ms` 预期落在同一量级。
- `blas.rs` 的 `scratch_graveyard` 保持裸 `GpuBuffer`（动态 push/clear、长度不固定，不是帧槽环）；`ibl/environment.rs`、`exposure.neutral`、`overlay/ui_vertex_ring.rs`、`blas.rs`/`tlas.rs` 的 `storage`/`scratch` 同理不替换。
- 写入协议（每帧全量 / 脏行增量 / GPU 原子环形分配）仍不从类型上表达，读代码继续按"声明类型 → 描述符绑定 → 写入调用点"三处判定。

## 材料清单

- 计划：[施工计划：GPUBuffer 封装](施工计划：GPUBuffer封装.md)（2026-12-03 立案）。
- 记录：上表三篇 + [功能流程导读](11.1-类型分类流程导读.md)。
- 代码落点：`ash_renderer/src/render/core/device/memory/frame_rings.rs`（新）、`memory/gpu_buffer.rs`（`GpuBuffer`）、`memory/resident_buffer.rs`（`ResidentBuffer`）、`memory/mod.rs`；替换点见 [11.1.1](11.1.1-FrameRings.md) / [11.1.2](11.1.2-ResidentBuffer.md) 的文件表。
- 底座：[CPU 与 GPU 异步访问：三种存储与更新策略](../../../笔记/资源更新与流送/CPU与GPU异步访问：三种存储与更新策略.md)。
