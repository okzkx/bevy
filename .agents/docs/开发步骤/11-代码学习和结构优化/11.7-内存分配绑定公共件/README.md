# 11.7 内存分配绑定公共件（任务面板）

> 2026-12-04 立案，✅ 2026-12-10 收官（分支 `goal/11.7`）。施工依据：[施工计划：内存分配绑定公共件](施工计划：内存分配绑定公共件.md)（2026-12-04 立案）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把 7 处"取 requirements → `find_type` → `allocate_memory` → `bind_*_memory` → 失败回收"的重复代码收成一个公共函数（落 `render/core/device/buffer/allocation/`），替换 3 份函数副本与 4 处内联块，并修掉 `passes/ibl/environment.rs` 绑定失败时漏 `free_memory` 的显存泄漏；为后续新增 GPU 资源提供唯一的内存分配入口，本段只做构造期回滚收敛与这一处泄漏修复，不引入通用 RAII guard 家族、不改 `Drop`/类型/WGSL/布局/BRP 与渲染结果。

**状态：✅ 收官（2026-12-10，分支 `goal/11.7`）**——判定线 1～7 全过，见 [11.7.4-判定线核销](11.7.4-判定线核销.md)；下表任务全部完成。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.7.1 | 口径复核（D1～D4）、按函数名重新定位 7 处与 `one_shot_readback.rs` 豁免、确认 `environment.rs` 泄漏、记基线 | [11.7.1](11.7.1-口径与清单.md) |
| 11.7.2 | 公共件落地 + 消除 `screen_gather` / `ssao_targets` / `hiz` 三份 `create_bound_memory` 副本 | [11.7.2](11.7.2-公共件与副本消除.md) |
| 11.7.3 | 替换 4 处内联（`attachment` / `environment` / `gpu_image` / `gpu_buffer`）+ 修 `environment` 泄漏 | [11.7.3](11.7.3-内联替换与泄漏修复.md) |
| 11.7.4 | 判定线核销、三处状态同步与收尾；D4 定「P2 不作」，记录理由 | [11.7.4](11.7.4-判定线核销.md) |

## 前置闸门

- **建议等 11.4 收官后再开工**：11.4 正在把 `render/core/device/memory/` 改名 `buffer/` 并按 `allocation/` + `form/` 分组，本段公共件落点依赖该目录形态；11.4 施工期间路径会漂移。
- 11.6 若先做，本段新增文件命名须符合 11.6 的命名判据；11.6 若后做，顺带审本段新文件即可。
- 开工前先记基线：`cargo test -p ash_renderer --lib` 通过数与测试名、`cargo clippy -p ash_renderer --all-targets` 告警数、7 处各自行数。
- 计划 §6 **D1～D4 未拍板**，11.7.1 需先定公共件落点、buffer 变体是否入段、错误路径形态、P2 是否入段。

## 判定线

草案见[施工计划 §4](施工计划：内存分配绑定公共件.md#4-判定线草案)，共 7 条；核心是"**副本清零**（`fn create_bound_memory` 零命中）+ **泄漏闭合**（绑定失败路径必有回收）+ **Drop 与调用点语义不变** + **净减 ~85 行重复**"。

## 已核实实测（2026-12-04，`goal/11.4` 工作区）

同一块"分配 + 绑定 + 失败回收"逻辑共 **7 处**：

| # | 现位置 | 形态 | 回收 |
|---|---|---|---|
| 1 | `render/core/target/attachment.rs:78-83` | 内联 | ✅ |
| 2 | `render/passes/gi/screen_gather.rs:816` `create_bound_memory` | 函数副本 | ✅ |
| 3 | `render/passes/ssao/ssao_targets.rs:572` `create_bound_memory` | 函数副本 | ✅ |
| 4 | `render/passes/visibility/hiz.rs:745` `create_bound_memory` | 函数副本 | ✅ |
| 5 | `render/passes/ibl/environment.rs:1319` 内联 `and_then` | 内联 | ❌ **漏** |
| 6 | `render/resident/assets/images.rs:142` `create_inner` | 内联 `inspect_err` | ✅ |
| 7 | `render/core/device/buffer/allocation/gpu_buffer.rs:112` `create_inner` | 内联（buffer 变体） | ✅ |

**豁免**：`render/core/device/readback.rs:174-186` 由 `OneShotReadback` 的 `Drop` 兜底，已经安全，本段不动。

## 材料清单

- 计划：[施工计划：内存分配绑定公共件](施工计划：内存分配绑定公共件.md)（2026-12-04 立案）。
- 规则正本：《[代码生成规范](../../../../rules/代码生成规范.md)》（一类型一职责、不引新依赖）。
- 相关背景：[11.4 resident 与 layout 结构优化](../11.4-resident与layout结构优化/README.md)（`device` 目录形态，本段落点前置）、[11.6 文件命名审查](../11.6-文件命名审查/README.md)（本段新增文件命名须与其判据一致）、[11.3 共享类型拆文件](../11.3-共享类型拆文件/README.md)（一类型一文件先例）、[11.1 GPUBuffer 封装](../11.1-GPUBuffer封装/README.md)（`GpuBuffer` 结构先例）。
