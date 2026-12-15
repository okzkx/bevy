# 13.4 聚类光照与透明前向管线重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.4` 的任务面板与施工计划。

**一句话说明**：本段按四层标杆重构屏幕空间聚类光照（`passes/lighting/` 5 文件 + `driver/prepare/cluster.rs` + 4 `.wgsl`）与透明前向层（`passes/transparent/` 5 文件 + `driver/prepare/transparent.rs` + 5 `.wgsl`）：拆解 577 行 `cluster.rs` 并把 `light_store.rs` 归位、将 `lighting` 与 `transparent` 的 `counts` 缓冲均迁入 `DeviceStorage`（退出 PCIe 写/原子争用）、去除 `cluster_port.rs` 的 `serde_json` 并修槽 0 无排空竞争、消除 `driver/prepare/cluster.rs` 3 处 `let _ =` 吞错；在透明层修复 `collect→sort` 缺失 `SHADER_WRITE` 的 WAW 同步隐患、补齐 `transparent_port`、消除每帧 840B `sort_passes.clone()`、落地无透明材质行真正跳过全部 105 趟 bitonic sort 与空前向 pass 的门控，并重构 `gbuffer_composite.wgsl` 提前调试早退与抽取 `common/ibl.wgsl`；本段不改变 PBR BRDF、点/聚光分簇与透明混合算法。

**当前状态：⬜ 已立案（2026-12-15，纯文档未开工）**

## 前置闸门

- [ ] `13.1 公共底座` 与 `13.2 常驻资源池` 已收官（依赖 `LightLedger` 修复、`36B` 管线模板、`OnceLog`）。
- [ ] 已确认 [总纲 D3 / D7](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.4.1 | `passes/lighting/` 四层拆解、`light_store.rs` 归位与 `counts` 迁显存 | `passes/lighting/`(5)、`resident/tables/light_store.rs`、`driver/prepare/cluster.rs` | 577 行 `cluster.rs` 拆入 `config/resources/passes/port`，`light_store.rs` 归位 `lighting/resources/`，`counts`（261 KiB–1 MiB/槽）迁 `DeviceStorage`，`LightingGpu::prepare` 收回 `write_slot` 并消除 3 处 `let _ =` 吞错（换 `OnceLog` warn） | 待施工 |
| 13.4.2 | `cluster_port` 强类型化与 `gbuffer_composite.wgsl` + `common/ibl.wgsl` 重构 | `passes/lighting/port/`、4 个光照 `.wgsl` | 依 D7 剥离 `cluster_port.rs` `serde_json`、修 `:234` 硬编码槽 0 无排空读、`:197` 魔数 `256` 换 `LIGHT_STORE_CAPACITY`、删哑元 `struct P`；`gbuffer_composite.wgsl` 将 `MODE_IBL_*`/`MODE_PROBE_BUCKETS` 早退提前到直接光/阴影循环前，抽 `common/ibl.wgsl` 与透明前向共享，提取 `apply_scgi`、用 `safe_normalize`、清 20 处步号注释 | 待施工 |
| 13.4.3 | `passes/transparent/` 四层重构、WAW 同步修复与无透明真跳过门控 | `passes/transparent/`(5)、`driver/prepare/transparent.rs`、5 个透明 `.wgsl` | 修 `transparent_passes.rs:231` `collect→sort` `Handoff::ComputeRead→ComputeReadWrite`（补 WAW 屏障）、`counts` 迁 `DeviceStorage` + `cmd_fill_buffer(0)`、消每帧 840B `sort_passes.clone()`、追踪 `has_transparent_material` 在 0 透明场景跳过全部 105 趟 sort + 108 屏障 + 空前向 pass、封装 `TransparentFrame::record_*`、复用 36B 管线模板、清 3 处死 `Resource` | 待施工 |
| 13.4.4 | 抽出 `passes/transparent/port/transparent_port.rs` | `transparent_gpu.rs:89-125` → `port/transparent_port.rs` | 将诊断回读与统计抽入强类型 `transparent_port.rs`，修复硬编码槽 0 无同步读取 | 待施工 |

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
