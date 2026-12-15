# 13.2 常驻资源池与光线求交基础设施重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.2` 的任务面板与施工计划。

**一句话说明**：本段重构 `render/resident/`（10 文件）并将 `render/ray_tracing/`（3 文件）与 `render/passes/ray_tracing/`（7 文件）合并为标准四层自治模块：拆分 1,021 行 `instance_table.rs` 并把 `mark`/`occ_mark`/`lod_level` 三环迁入 `DeviceStorage`、修复 `MeshPool` 空迁移与空闲合并/`LightLedger` 帧槽位图并增补 `unpack_frame_uniforms`、将 `RAY_TRACING_SET_DESC` 拆分为常驻 `RAY_SCENE_SET_DESC` 与按需懒分配 `RAY_DEBUG_SET_DESC`（默认省 ≥33 MiB VRAM 并在 resize 时不再拖累 GI）、收回 `driver/prepare/ray_tracing.rs` 219 行至 `RayTracingGpu::prepare`、闭合 3 处 AS 半建泄漏并修复 `ray_debug.wgsl` MASK 隐身与 PCIe 原子争用；本段不改变 352B `FrameUniforms` 布局与 TLAS/BLAS 硬件光线求交语义。

**当前状态：✅ 收官（2026-12-15，四项任务、光追专项与双场景 release 核销全过）**

## 前置闸门

- [x] `13.1 公共底座与 Vulkan 核心设施重构` 已收官（依赖 `common::ppm`、`one_shot_readback` 修复与 `core` 标准件）。
- [x] 已确认 [总纲 D3 / D4 / D6](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.2.1 | 拆分 `instance_table.rs` 并迁移 3 条纯 GPU 环至 `DeviceStorage` | `render/resident/tables/instance_table.rs`(1,021L) | 拆出 `instance_records.rs`（ABI + `pack_*`/`decode_*` 互逆单测），`mark`/`occ_mark`/`lod_level` 迁 `DeviceStorage`，消除 13 参 `create_descriptor_objects` 与 `32B→36B` 失真注释 | ✅ 已完成（[记录](13.2.1-拆分instance_table并迁三环至显存.md)） |
| 13.2.2 | 修复 `MeshPool`、`GpuImage`、`BindlessTextureTable`、`FrameUniformTable` 与 `LightRecord` | `render/resident/` 其余 9 文件 | 修 `MeshPool` 空迁移 `VUID-01988`、加空闲合并与 `MeshSlot` 入参（清 2× `too_many_arguments`），删 `ImageCache::commit` 死方法，补 `unpack_frame_uniforms`，修 `LightLedger` 帧槽位图与原子刷新，拆 `light_record.rs`（`offset_of!` + 清 `too_many_arguments`） | ✅ 已完成（[记录](13.2.2-修复常驻资产池与表边界缺陷.md)） |
| 13.2.3 | 合并 `render/ray_tracing/` 入 `passes/ray_tracing/` 并拆分 `RAY_SCENE`/`RAY_DEBUG` 集 | `render/ray_tracing/`(3) + `passes/ray_tracing/`(7) + `passes/gi/` 9 测归位 | 单目录四层骨架落地，9 个错放 GI 单测归回 `passes/gi/`，`RAY_SCENE_SET_DESC` 与分辨率无关且 `RAY_DEBUG_SET_DESC` 仅 `debug=true` 懒分配（默认省 33–132 MiB VRAM） | ✅ 已完成（[记录](13.2.3-合并光追目录拆集与收口prepare.md)） |
| 13.2.4 | 收口 `RayTracingGpu::prepare`、修 AS 泄漏/布局 VUID 与 4 个光追 WGSL | `passes/ray_tracing/`、`driver/prepare/ray_tracing.rs`(219L)、4 个 RT `.wgsl` | 删 `prepare_parts_mut()`、修空场景误标 `Recorded` 与 `[0,1]` 硬编码、闭 3 处 AS 半建泄漏与 `BlasRegistry::retire` 漏清 `pending`、删 `ray_tracing_readback.rs` 复用 `one_shot_readback`（修 `GENERAL` 布局恢复）、修 `ray_debug.wgsl` MASK 隐身/法线余子矩阵/workgroup 局部原子归约 | ✅ 已完成（[记录](13.2.4-光追WGSL修复与双场景核销.md)） |

## 判定线草案摘要

1. `mark`/`occ_mark`/`lod_level` 移入 `DEVICE_LOCAL`，默认关闭光追调试时省 ≥33.2 MiB（1080p）/ ≥132.7 MiB（4K）VRAM；resize 窗口期间 GI 不再丢失 TLAS 集绑定。
2. `MeshPool` 空迁移、`LightLedger` 帧槽位图、3 处 AS 构造泄漏、`BlasRegistry::retire`、`ray_tracing_readback` 布局恢复 VUID 均闭合且配单测或验证层复核。
3. `ray_tracing_port.rs:212` `.expect()` 清零（转用 `common::ppm`），`0..2` 硬编码改 `0..MAX_FRAMES_IN_FLIGHT`，9 个 GI 单测归位 `passes/gi/`。
4. 光追调试视图（含 MASK 镂空物体）与 GI 光追回采回归全绿，Validation Layer + SyncVal 零 VUID。

## 边界

- 默认按 D4 保持 `lod_table_rings`（12 MiB）与 `FrameUniforms` 352B 布局不变（不改动 `driver/upload` 主链路）。
- `light_store.rs` 迁入 `passes/lighting/resources/` 留待 `13.4` 协同完成（本段先完成 `LightLedger` 缺陷修复与 `light_record.rs` 拆分）。
- 不修改硬件光追算法本身（不新增多弹射或 RTXDI 等新特性）。

## 材料

- [施工计划：常驻资源池与光线求交基础设施重构](施工计划：常驻资源池与光线求交基础设施重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[测试规范与方式](../../../../rules/测试规范与方式.md)
