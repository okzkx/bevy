# 13.9 帧编排录制主干与观测统计重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.9` 的任务面板与施工计划。

**一句话说明**：本段收口全仓渲染主干 `render/{frame,stats,mod.rs}`、`passes/mod.rs`、`driver/` 核心编排与入口 `lib.rs`/`main.rs`（共 26 文件）：把 720 行 `draw_frame.rs` 拆为 4 个清晰阶段函数并修正 `prepare_ray_tracing` 先于 `gi_ray_set` 读取（根治首帧/resize GI 掉帧）、优化 `record_frame.rs` 在严格保留九段显式录制序的前提下批量合并 12 处进出场屏障/去全函数 `unsafe_op_in_unsafe_fn`/零堆分配提交、把窗口 resize 的 10 次连续 `device_wait_idle()` 合为 1 次并把 `GiGpu` 纳管进统一重建链、把 `GpuTimer` 4 次查池合为 1 次并修复 `SegmentId::Composite` 双重记账与按 D5 落地 F32 `rings_shadow_ms` 子段细分、最后大幅裁剪 `render/mod.rs` 重出口门面（296 → ~150）并清理全部过时注释；本段不引入动态 RenderGraph 或 `Box<dyn RenderFeature>`。

**当前状态：✅ 已收官（2026-12-15，分支 `goal/13.9`；5/5 判定线实测全绿，308/308 单测 + clippy 0 告警 + 双场景 5× resize 0 VUID / 0 SYNC）**

## 前置闸门

- [x] `13.3`～`13.8` 全部渲染功能自治重构与资产流送重构已收官（各 `*Gpu::prepare`、`IblGpu`、`OverlayGpu`、`PostChainDraw` 均已就位）。
- [x] 已确认 [总纲 D5 / D8](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 关于 F32 细分与 `render/mod.rs` 门面裁剪的拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.9.1 | 瘦身 `draw_frame.rs`（720L→214L）与修 GI 首帧/resize 掉帧顺序 | `driver/render_loop/{draw_frame,scene_stage,feature_stage,submit_stage,stage_state,frame_input,mod,prepare/*}.rs` | 拆 4 个私有阶段函数（`prepare_scene_and_ubos`/`prepare_features`/`record_and_present`/`record_frame_trace`）、将 `prepare_ray_tracing` 提到 `gi_ray_set` 读取之前、去重 3 处 `scene_clean`、把脆弱的 `include_str!("draw_frame.rs")` 单测替换为真实契约断言 | ✅ 完成（`0f936ac26`，[施工记录](13.9.1-draw_frame四阶段拆分与求交优先顺序修复.md)） |
| 13.9.2 | 优化 `record_frame.rs` 屏障合批、零分配提交与统一 `RenderFeatures` | `render/frame/{record_frame,frame_pool,render_features}.rs`、`image_barrier.rs`、`gbuffer/frame_draw.rs` | 严格保留九段显式录制序；删除全函数 `#[allow(unsafe_op_in_unsafe_fn)]`；合批段 ① 7 道与段 ④ 出场 5 道屏障；提交期 4 个 `Vec` 换栈数组 `[_; 2]`；用 `PostChainDraw::record_neighborhood_with` 闭包闭合 `begin/end_rendering`；统一 `RenderFeatures`（`GiFeatureDraw`/`SsaoFeatureDraw`）；`FramePool::{wait_for_slot,record_frame}` 统一返 `common::error::Result` | ✅ 完成（`bd1051944`，[施工记录](13.9.2-record_frame屏障合批零分配提交与RenderFeatures收敛.md)） |
| 13.9.3 | 单次 `device_wait_idle` Resize（纳管 `GiGpu`）与 `GpuTimer` / `SegmentId::Composite` / F32 修复 | `driver/resize.rs`、`render/stats/`、`driver/diagnostics/`、`remote/census/perf.rs` | 将 `resize.rs` 10 次连续 `device_wait_idle()` 缩为 **1 次**并把 `GiGpu::resize_idle` 纳入 `rebuild_size_dependent`；`GpuTimer::fetch_frame(slot)` 4 次查池合为 1 次并统一 `NOT_READY` 缓存、删死 `fetch_gi`；修 `SegmentId::Composite` 双重记账（拆分为 `gpu_composite_ms` + `gpu_transparent_ms`）、对齐 `TimestampPoint` 文档与修 `④.7` 冲突；拆 `perf_ledger.rs` 与 `frame_trace.rs`、`monitor_history` 改 `VecDeque`；按 D5 实现 F32 `rings_scene_prep_ms` 五子段细分且保留旧 BRP 键 `rings_shadow_ms` 100% 兼容 | ✅ 完成（`321a50094`，[施工记录](13.9.3-单次wait_idle重建与GpuTimer单次查池及F32细分.md)） |
| 13.9.4 | `driver/` 归位清理与 `render/mod.rs` 门面大裁剪 | `driver/{mod,vulkan_lifecycle,pacing,ring,streaming,view/*}`、`render/mod.rs`、`passes/*/mod.rs`、`main.rs` | `refresh_auto_wb_snapshot` 迁 `driver/view/grade.rs` 并泛化为 `refresh_color_scope_snapshot`；移除 `driver/view/scene.rs` 跨层 `impl FrameUniformTable`；`pacing.rs` 加变更守卫；`ring.rs`/`streaming.rs` 复用 scratch；对齐 `vulkan_lifecycle.rs` `init_chain!`；裁剪 `render/mod.rs`（331 → 148 `pub` / 164 总计，删 22 处内部回环与 53 处死导出、收拢全部 `<feature>_port` 并留台账）；清过时注释 | ✅ 完成（`c4e132610`，[施工记录](13.9.4-driver归位清理与render门面大裁剪及双场景验收.md)） |

## 判定线草案摘要

1. `record_frame.rs` 完整保留九段显式 Vulkan 录制序，零全函数 `unsafe_op_in_unsafe_fn`，热路径提交零 `Vec` 堆分配，段 ①/⑤ 合批屏障在 SyncVal 下 **0 VUID / 0 SYNC-HAZARD**。
2. 窗口单次 resize 全链路仅调用 **1 次** `device_wait_idle()`，且 `GiGpu` 同步重建完毕、首帧/resize 后 GI 零掉帧。
3. `GpuTimer` 每帧仅 1 次 `vkGetQueryPoolResults`，`SegmentId::Composite` 不再把透明层计入光照合成耗时，F32 子段拆分生效且 `ash/perf_stats` 旧键 `rings_shadow_ms` 100% 兼容。
4. `draw_frame.rs` 压至 `≤ 300` 行，`render/mod.rs` 重出口裁剪至 `~150` 且留清晰变更账，`cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿。

## 边界

- 严禁引入动态 `Box<dyn RenderFeature>` 或通用 RenderGraph，必须保持 `record_frame.rs` 显式顺序清晰直读。
- 不改变既有 93 个 BRP 方法的字段兼容性（F32 仅新增细分键，严格保留旧 `rings_shadow_ms` 总和键）。
- 不在本段大改 `overlay/` 与 `remote/`（仅保编译适配，由 `13.10` 全面重构）。

## 材料

- [13.9.1 `draw_frame` 四阶段拆分与求交优先顺序修复](13.9.1-draw_frame四阶段拆分与求交优先顺序修复.md)
- [13.9.2 `record_frame` 屏障合批、零分配提交与 `RenderFeatures` 收敛](13.9.2-record_frame屏障合批零分配提交与RenderFeatures收敛.md)
- [13.9.3 单次 `device_wait_idle` Resize、`GpuTimer` 单次查池与 F32 细分](13.9.3-单次wait_idle重建与GpuTimer单次查池及F32细分.md)
- [13.9.4 `driver/` 归位清理、`render/mod.rs` 门面大裁剪与双场景验收](13.9.4-driver归位清理与render门面大裁剪及双场景验收.md)
- [施工计划：帧编排录制主干与观测统计重构](施工计划：帧编排录制主干与观测统计重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[待修复清单 F32](../../待修复清单/待修复清单.md)
