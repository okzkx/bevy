# 11.2 注释版本号清理（任务面板）

> 2026-12-03 立案，⬜ 未开工。施工依据：[施工计划：注释版本号清理](施工计划：注释版本号清理.md)（2026-12-03 立案）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把 `ash_renderer` 全部 `.rs` 注释按《代码生成规范》§3 逐文件校验，删掉版本号前缀（"10.3 SSR：""9.7.2 空间滤波的……"）、段文档指针、日期、排障编号与"原本/此前/收官态"一类演进叙事，只留"现在这段代码做什么、为什么、坑在哪"；由多个 SubAgent 分片并行识别改写、主 Agent 统一口径与抽验合并。本段不改任何代码、WGSL、布局与 BRP 契约。

**状态：⬜ 已立案（2026-12-03 用户增补）**——未施工，判定线尚未开始，下表任务全为待办。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.2.1 | 分流口径定稿 + 全树候选清单（按文件行号 + 形态） | 开工时建 `11.2.1-候选口径与清单.md` |
| 11.2.2 | SubAgent 四片并行改写（gi 两片、渲染其余、driver/scene/remote/overlay），存疑交主 Agent | 开工时建 `11.2.2-分片改写记录.md` |
| 11.2.3 | 合并抽验、全树复扫与状态同步 | 开工时建 `11.2.3-判定线核销.md` |

## 前置闸门

- 施工前先记录基线：`cargo test -p ash_renderer --lib` 通过数、`cargo clippy` 告警数与"坑："注释清单（计划判定线 2、6 的对照基线）。
- 计划 §6 待决 D1（段文档指针去留）必须在 11.2.1 里定死后再派发 SubAgent，否则四片会对同一形态给出不同处理。

## 判定线

草案见[施工计划 §4](施工计划：注释版本号清理.md#4-判定线草案)，共 7 条；核心是"只动注释、版本号删净、坑点零丢失、语义不失真"。施工完成后逐条核销并入上表对应记录。

## 分片规划（写入集互不重叠）

| 分片 | 负责路径 | 预计候选量 |
|---|---|---|
| A1 | `render/passes/gi/{mod,volume,view}` + `render/passes/gi/mod.rs` 相关 | gi 片区约 60 处按两 Agent 均分 |
| A2 | `render/passes/gi/{estimation,filtering,allocation,screen_gather}` + `driver/host/frame/gi.rs` | 同上 |
| B | `render/passes/{reflection,post,shadow,lighting,ambient,sky}` | 单 Agent |
| C | `render/resident/**` + `render/core/**` + `render/passes/{ibl,gbuffer,transparency,ray_tracing,visibility}` | 单 Agent |
| D | `driver/**`（除 `host/frame/gi.rs`）+ `scene/**` + `remote/**` + `overlay/**` | 单 Agent |

## 材料清单

- 计划：[施工计划：注释版本号清理](施工计划：注释版本号清理.md)（2026-12-03 立案）。
- 口径：[代码生成规范](../../../../rules/代码生成规范.md) §3（代码注释规则，本段验收口径的正本；§3.1 两纪律、§3.2 注释必须与代码同真、§3.3 写法）。
