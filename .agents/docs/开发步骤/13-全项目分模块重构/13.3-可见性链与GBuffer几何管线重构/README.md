# 13.3 可见性链与 GBuffer 几何管线重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.3` 的任务面板与施工计划。

**一句话说明**：本段重构 GPU-Driven 可见性链（`passes/visibility/` 9 文件 + `driver/prepare/{culling,lod,indirect}` 4 文件 + 4 个 `.wgsl`）与主几何 G-Buffer（`passes/gbuffer/` 4 文件 + 2 个 `.wgsl`）：将 847 行 `hiz.rs` 及剔除/遮挡/LOD/Indirect 按四层骨架重组并把 `HizPyramid.initialized` 改为 `on_submitted` 发布、消除 Hi-Z level 0 75% 死显存（依 D3）、由 `VisibilityGpu::prepare` 收回 420 行 driver 准备逻辑并修复 `OcclusionVerdict` 优先级反转 / 跳帧空读 / 关闭面板仍每帧扫 1.2 MiB / `probe_occlusion_entries` N 次全 GPU 停顿 / 3 处冗余 `VERTEX_SHADER` 屏障；同时把 `gbuffer` 采样器升进程级、复用 `13.1` 36B 管线模板、解耦 `PostInput.gbuffer` 并订正失真 `32B` 注释与日志；本段不改变视锥剔除、保守 Hi-Z 遮挡、迟滞 LOD 与 4-MRT G-Buffer 渲染算法。

**当前状态：✅ 收官（2026-12-15，四组提交已验通过并入主干；256 单测与 clippy 全绿，双场景 0 VUID/SYNC，Sponza/Emerald 显存较 13.2 再降 13.7/14.5 MiB）**

## 前置闸门

- [x] `13.1 公共底座与 Vulkan 核心设施重构` 与 `13.2 常驻资源池与光线求交基础设施重构` 已收官。
- [x] 已确认 [总纲 D3](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 关于 Hi-Z 半分辨率起建的拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.3.1 | 按四层骨架重组 `passes/visibility/`、解剖 847 行 `hiz.rs` 并优化按 mip 缓存探针 | `passes/visibility/` + `core/record/compute.rs` | 落地四层骨架、`hiz.rs` 拆分、`ImageBarrier::with_range`、`on_submitted` 发布、`OcclusionVerdict` 唯一裁决、去冗余 `VERTEX_SHADER`、`probe_occlusion_entries` 按 mip 缓存 | ✅ 完成（[`2b1bddac5`](13.3.1-四层重组与hiz解剖及探针缓存.md)） |
| 13.3.2 | 半分辨率 Hi-Z 金字塔（D3 独立可回退提交） | `passes/visibility/` + 2 `.wgsl` | `max(w/2,1)` 起建消除 75% 死显存与 mip 0 未初始化回读，全 `[1..=4096]` mip 映射单测 + `tools/hiz_test.py` 6/6 全过 | ✅ 完成（[`22ba43a2a`](13.3.2-半分辨率HiZ金字塔.md)） |
| 13.3.3 | `VisibilityGpu::prepare` 收回 420 行驱动备料与按需诊断门控 | `passes/visibility/` + `driver/prepare/visibility.rs` + `overlay/` + `remote/draw_stats.rs` | 420L 收敛至 61L 薄壳，面板关闭/跳帧零拷出零扫描，`draw_stats` 按需回读精确一致，5 项单测全绿 | ✅ 完成（[`9ff5ad729`](13.3.3-VisibilityGpu收回备料与按需诊断门控.md)） |
| 13.3.4 | 重构轻量模块 `passes/gbuffer/`、静态采样器/池复用与 `GBufferFrameDraw` | `passes/gbuffer/` + `record_frame.rs` + `prepare/post.rs` + `gbuffer_write.wgsl` | 进程级静态采样器与 `reset_descriptor_pool` 复用、36B 模板与日志订正、`GBufferFrameDraw` 收拢 3 处罗列、10 次 resize 零 VUID | ✅ 完成（[`c5fe2e1c7`](13.3.4-GBuffer重构与GBufferFrameDraw及终验.md)） |

## 判定线草案摘要

1. 视锥剔除、Hi-Z 遮挡（含 `OcclusionGate` 防跳变）、迟滞 LOD 与 Indirect Draw 全套单测及 BRP 自检全绿。
2. `OcclusionDiagnostics` 与 `FrameTrace` 判定零矛盾；`probe_occlusion_entries` 单次多条目探测仅按 mip 级回读一次。
3. 依 D3 启用的半分辨率 Hi-Z 金字塔省 75% 金字塔 VRAM，`read_hiz_census` 统计完全有效无未初始化 mip 0 读回。
4. `passes/visibility/` 保留 `visibility::cull::{frustum_planes,aabb_visible}` 对 `passes/shadow` 的稳定契约；`gbuffer` 失真 `32B` 注释日志归零；验证层 + SyncVal 零 VUID。

## 边界

- 严格保留 `visibility::cull::{frustum_planes,aabb_visible}` 的公开签名与语义，避免惊动已收官的 `12.4 Shadow`。
- 不改剔除保守策略、LOD 屏幕覆盖阈值公式或 G-Buffer 4-MRT 格式布局。
- `record_frame.rs` 对 `GBufferFrameDraw` 的全面调用收口可在本段顺带对齐，跨特征总线汇总统一由 `13.9` 完成。

## 材料

- [施工计划：可见性链与 GBuffer 几何管线重构](施工计划：可见性链与GBuffer几何管线重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[测试规范与方式](../../../../rules/测试规范与方式.md)
