# 13.1 公共底座与 Vulkan 核心设施重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.1` 的任务面板与施工计划。

**一句话说明**：本段全面重构 `common/`（4 文件）与 `render/core/`（58 文件）底座并同步清理 5 个公共 `.wgsl` 与 `Cargo.toml` 冗余依赖：先止血 `Context::new` pNext 链规范违规与 `Uploader::new` 半建泄漏等 P0 缺陷、通过下沉 `half_to_f32` 与 `octahedral` 根除 `core → passes` 反向依赖，再修复 `ImageBarrier::record_with_memory`/`Swapchain`/`OneShotReadback`/`DescriptorWriter`/`image_upload` 同步与边界缺陷，统一沉入 6 项跨模块复用的公共标准件（LE 读取、PPM、一次性图像初始化、36B 顶点管线模板、描述符池分配、栈数组绑定），最后拆解 `context/init.rs` 与 `swapchain.rs` 超大文件并清零核心死代码与失真注释；本段不改变任何渲染算法、不新增依赖、不修改上层功能行为。

**当前状态：✅ 收官（2026-12-15，四项任务与双场景 release 核销全过）**

## 前置闸门

- [x] `13.0 基线冻结与契约加固` 已收官。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.1.1 | P0 规范/泄漏止血与反向依赖解环 | `context/init.rs`、`transfer/uploader.rs`、`core/port_error.rs`、`common/bytes.rs`、`core/math/octahedral.rs` | 消除 `VUID-02830`、支持校验 `texture_compression_bc` 与 `debug_utils`、`Uploader::new` 失败零泄漏、`core` 零反向引用 `passes` | ✅ 已完成（[记录](13.1.1-P0规范泄漏止血与反向依赖解环.md)） |
| 13.1.2 | 核心同步、交换链、回读与描述符缺陷修复 | `barrier/`、`swapchain/`、`one_shot_readback.rs`、`image_upload.rs`、`descriptor_writer.rs`、`target/color.rs` | `record_with_memory` 尊重每条内存屏障阶段掩码且零堆分配、`Swapchain` 拒 0 尺寸并清理 `images`、`OneShotReadback` 边界与布局校验闭环、`DescriptorWriter` 句柄判空准确 | ✅ 已完成（[记录](13.1.2-核心同步交换链回读与描述符缺陷修复.md)） |
| 13.1.3 | 下沉 6 项全仓共享底座标准件 | `common/{bytes,ppm,once_log}.rs`、`core/device/one_shot_image.rs`、`core/binding/descriptor_pool.rs`、`core/pipeline/graphics.rs`、`core/record/` | 补齐对称小端读取、零 `expect` PPM 写出、`OnceLog`、一次性图像转布局+清零、描述符池分配、36B 顶点管线模板与栈数组 `[vk::DescriptorSet; 8]` 绑定 | ✅ 已完成（[记录](13.1.3-下沉6项全仓共享底座标准件.md)） |
| 13.1.4 | 大文件拆分、死代码与 `#[allow]` 清零及底座注释订正 | `context/{instance,physical_device,init}.rs`、`swapchain/`、`barrier/`、`Cargo.toml`、公共 `.wgsl` | 单文件清晰拆分、移除 6 处死代码与未使用 `[dev-dependencies] naga`、消除 `record/compute.rs` `too_many_arguments` 与 `init.rs` `transmute`、全订正失真注释与断链 | ✅ 已完成（[记录](13.1.4-大文件拆分死代码清零与双场景核销.md)） |

## 判定线草案摘要

1. `render/core` 对 `passes`/`resident` 静态 grep 依赖数为 **0**；`VUID-02830` 与半建泄漏闭合；Validation Layer（含 SyncVal）零新增/存量核心 VUID。
2. 6 项底座标准件均有独立单测覆盖；热路径 `DescriptorSet` 绑定与 `ImageBarrier::record_with_memory` 零堆分配。
3. 确认清理 `frame_parity`、`resident_buffer`、`resident_usage`、`one_shot_readback`、`transfer/batch` 全部死代码及 `Cargo.toml` 闲置 `naga`。
4. `cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿，Sponza/Emerald 画面与性能持平 `13.0` 基线。

## 边界

- 仅对 `common/` 与 `render/core/` 实施结构重构；上层 `passes/`/`driver/`/`overlay/`/`remote/` 仅做必要的 import 路径过渡重导出或极小适配，不提前大改上层业务。
- 不更改 `FrameUniforms` 352B ABI（仅订正 `shaders/common/frame.wgsl:1,4` 失真注释 `336B → 352B`）。
- 不新增任何 Rust crate 依赖。

## 材料

- [施工计划：公共底座与 Vulkan 核心设施重构](施工计划：公共底座与Vulkan核心设施重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[System 错误处理规范](../../../../rules/System错误处理规范.md)、[待修复清单 §3.4](../../待修复清单/待修复清单.md)
