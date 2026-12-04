# 11.3 共享类型拆文件（任务面板）

> 2026-12-03 立案，✅ 2026-12-04 收官（本次交付 13 个文件）。施工依据：[施工计划：共享类型拆文件](施工计划：共享类型拆文件.md)（2026-12-03 立案）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把《代码生成规范》§2.2「共享类型与文件归属：一类型一文件」回填到 `ash_renderer` 的既有文件，把仍捆绑两个及以上顶层共享类型（`pub` / `pub(crate)` / `pub(in …)` 的 `struct` / `trait` / `enum`）的 `.rs` 拆成"目录 + `mod.rs` 重导出"，让每个共享类型各占一个文件、旧导入路径保持不变；由多个 SubAgent 按分片并行搬移、主 Agent 统一口径与抽验合并。本段只管文件归属，不改类型名/字段/方法体/注释与行为，也不改 WGSL、布局与 BRP 契约。

**状态：✅ 收官（2026-12-04）**——`goal/11.3` 分支。含 ≥2 个顶层共享类型的文件 84 → 71，本次交付 13 个文件（`set_layout`、`drawlist`、`frame/{input,culling,gi}`、`ssao_pass`、7 个 `scene/mechanism/**`）；基线 371 个类型名零丢失，新增 `BufferHandle`（memory 整理）。库测试 174、clippy 0 告警与基线一致。**其余 71 个候选文件未拆**，清单见 [11.3.3](11.3.3-分片迁移记录.md) §五，留待后续批次。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.3.1 | §2.2 分流口径定稿 + 全树候选清单、定迁移形态、`set_layout.rs` 微试点 | [11.3.1-口径与候选清单](11.3.1-口径与候选清单.md) ✅ |
| 11.3.2 | 绑定与设备层试点（`render/core/binding/**`、`render/core/device/**`） | [11.3.2-绑定与设备层试点](11.3.2-绑定与设备层试点.md) ✅ |
| 11.3.3 | A/B/C/D 四片并行迁移（passes / resident+stats+frame / driver+common / scene+remote+overlay），写入集不重叠 | [11.3.3-分片迁移记录](11.3.3-分片迁移记录.md) ✅ |
| 11.3.4 | 合并抽验、类型清单守恒复扫与状态同步 | [11.3.4-判定线核销](11.3.4-判定线核销.md) ✅ |

## 前置闸门

- 施工前先记录基线：`cargo test -p ash_renderer --lib` 通过数、`cargo clippy -p ash_renderer --all-targets` 告警数，以及拆前全树顶层共享类型名集合（判定线 1、3 的对照基线）。
- 计划 §6 待决 D1（迁移形态）与 D4（分批范围）必须在 11.3.1 里定死后再派发 SubAgent，否则四片会对同一形态给出不同处理。
- 计划 §6 待决 **D0（Table 单数化 / `LightStore` 合并）**：单数化改名（含 `LightClusters→LightClusterTable`、`LightTable→LightStore`）已于 2026-12-03 就地执行，11.3 基线用新名；剩余 `LightStore` 合成进 `LightClusterTable` 的合并已立案为 **11.5「Light 代码优化」**，不在本段，本段只搬文件。
- 与 11.2 的时序（§6-D5）：两段改同一批 `.rs`，倾向先收官 11.2 再开工本段，避免同文件冲突。

## 判定线

草案见[施工计划 §4](施工计划：共享类型拆文件.md#4-判定线草案)，共 7 条；核心是"只搬不改、类型清单守恒、旧导入路径可用、零行为变化"。施工完成后逐条核销并入上表对应记录。

## 分片规划（写入集互不重叠）

| 分片 | 负责路径 | 备注 |
|---|---|---|
| A | `render/passes/**` | 大户优先（`color_scope` 10、`exposure`/`bloom`/`gi/mod` 6） |
| B | `render/resident/**` + `render/stats/**` + `render/frame/**` | 含 `surface_cache.rs` 等表文件 |
| C | `driver/**` + `common/**` | — |
| D | `scene/**` + `remote/**` + `overlay/**` | 含 `entity_tree.rs` 8、`residency.rs` 7 |

试点文件 `render/core/binding/set_layout.rs`（6 类型）由 11.3.1 先单独做通，作为四片范本。

## 材料清单

- 计划：[施工计划：共享类型拆文件](施工计划：共享类型拆文件.md)（2026-12-03 立案）。
- 口径：[代码生成规范](../../../../rules/代码生成规范.md) §2.2（共享类型与文件归属：一类型一文件，本段验收口径的正本）。
- Table 定义正本：`ash_renderer/src/render/core/binding/table.rs`（`pub(crate) trait Table`，一个集 ↔ 一张表的定义与单数命名规则）。
- 相关背景：[11.1 GPUBuffer 封装](../11.1-GPUBuffer封装/README.md)（改字段类型的相邻段）、[11.2 注释版本号清理](../11.2-注释版本号清理/README.md)（改注释文本、与本段同批 `.rs`，注意时序）。
