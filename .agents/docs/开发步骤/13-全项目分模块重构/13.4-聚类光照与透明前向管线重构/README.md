# 13.4 聚类光照与透明前向管线重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.4` 的任务面板与施工计划。

**一句话说明**：本段按四层标杆重构屏幕空间聚类光照（`passes/lighting/` 5 文件 + `driver/prepare/cluster.rs` + 4 `.wgsl`）与透明前向层（`passes/transparent/` 5 文件 + `driver/prepare/transparent.rs` + 5 `.wgsl`）：拆解 577 行 `cluster.rs` 并把 `light_store.rs` 归位、将 `lighting` 与 `transparent` 的 `counts` 缓冲均迁入 `DeviceStorage`（退出 PCIe 写/原子争用）、去除 `cluster_port.rs` 的 `serde_json` 并修槽 0 无排空竞争、消除 `driver/prepare/cluster.rs` 3 处 `let _ =` 吞错；在透明层修复 `collect→sort` 缺失 `SHADER_WRITE` 的 WAW 同步隐患、补齐 `transparent_port`、消除每帧 840B `sort_passes.clone()`、落地无透明材质行真正跳过全部 105 趟 bitonic sort 与空前向 pass 的门控，并重构 `gbuffer_composite.wgsl` 提前调试早退与抽取 `common/ibl.wgsl`；本段不改变 PBR BRDF、点/聚光分簇与透明混合算法。

**当前状态：✅ 收官（2026-12-15，四组提交已验通过并入主干；259 单测与 clippy 全绿，Sponza 0 透明 `gpu_compute_ms` 降 73%、`AlphaBlendModeTest` 与 Emerald 透明排序全绿，三场景 0 VUID/SYNC）**

## 前置闸门

- [x] `13.1 公共底座` 与 `13.2 常驻资源池` 已收官（依赖 `LightLedger` 修复、`36B` 管线模板、`OnceLog`）。
- [x] 已确认 [总纲 D3 / D7](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.4.1 | `passes/lighting/` 四层拆解、`light_store.rs` 归位与 `counts` 迁显存 | `passes/lighting/`、`resident/tables/light_store.rs`、`driver/prepare/cluster.rs` | 577L `cluster.rs` 拆四层、`light_store` 归位、`counts` 迁 `DeviceStorage`、`LightingGpu::write_slot`/`on_submitted`、消 3 处 `let _ =` 吞错 | ✅ 完成（[`9bb1d6273`](13.4.1-聚类光照四层拆解与counts迁显存.md)） |
| 13.4.2 | 强类型 `lighting/port/` 与 `gbuffer_composite` + `common/ibl.wgsl` 重构 | `passes/lighting/port/`、`remote/features/cluster.rs`、3 个 `.wgsl` | 依 D7 零 `serde_json`、修槽 0 竞态与魔数 256、`MODE_PROBE_BUCKETS`/`MODE_IBL_*` 提前早退、`ibl_compose_terms` 共享、`apply_scgi` + `safe_normalize` | ✅ 完成（[`d97316985`](13.4.2-强类型光照控制面与WGSL重构.md)） |
| 13.4.3 | `passes/transparent/` 四层重构、WAW 修复、`counts` 迁显存与抽出 `port` | `passes/transparent/`、`record_frame.rs`、`prepare/transparent.rs` | `collect→sort` 升 `ComputeReadWrite`、`counts` 迁显存 + GPU `cmd_fill_buffer(0)`、消 840B 克隆、`TransparentFrame::record_*`、抽出 `port/transparent_port.rs` | ✅ 完成（[`3b6404770`](13.4.3-透明层四层重构与WAW同步修复及port抽出.md)） |
| 13.4.4 | 0 透明材质真跳过门控（D3 独立可回退提交） | `drawlist/instance_rings.rs`、`passes/transparent/`、`draw_frame.rs` | `write_material_ring` 实时聚合 `has_transparent_material`，0 透明跳过 105 sort + 108 屏障 + 空前向 pass，`0→1→0` 单测与三场景实测全过 | ✅ 完成（[`c55ac7e25`](13.4.4-0透明真跳过门控与三场景终验.md)） |

## 判定线草案摘要

1. SyncVal 零 WAW/RAW 告警；`lighting` 与 `transparent` 的 `counts` 缓冲均驻留 `DEVICE_LOCAL`。
2. 0 透明材质场景下，透明段跳过全部 105 趟 bitonic dispatch、108 屏障与空动态渲染 pass（BRP `perf_stats` / `frame_trace` 实测兑现）。
3. 含透明物体场景（双色半透、叠加排序、多光源混合）通过 `transparent_sort_check` 与视觉验收，与 `13.0` 基线画面一致。
4. `cluster_census`、`light_list`、`light_add/update/remove` 等 BRP 回归全绿，保留 `LightClusterTable` 给 `12.3 GI` 的稳定契约。

## 边界

- 保持 `LightClusterTable`、`LIGHT_STORE_CAPACITY == 256`、`LIGHT_RECORD_SIZE == 64` 契约不动，保证零惊动 `12.3 GI`。
- 不改变屏幕空间 3D 分簇网格维度、Bitonic Sort 算法本身或 Filament PBR 公式。
- 不在本段重写 `remote/features/`（保持现有 BRP JSON 兼容，由 `13.10` 统一收口调用新强类型 port）。

## 材料

- [施工计划：聚类光照与透明前向管线重构](施工计划：聚类光照与透明前向管线重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[System 错误处理规范](../../../../rules/System错误处理规范.md)
