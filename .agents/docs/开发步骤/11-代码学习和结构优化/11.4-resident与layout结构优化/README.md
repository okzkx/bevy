# 11.4 resident 与 layout 结构优化（任务面板）

> 2026-12-04 立案，✅ 2026-12-10 收官；同日按 11.2、11.3 收官后的现役代码重新计划。施工依据：[施工计划：resident 与 layout 结构优化](施工计划：resident与layout结构优化.md)（2026-12-04 立案；同日按用户裁定放宽 D3 后重写范围，并按现役代码复扫文件规模、引用点与登记条数）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把 `render/resident` 按《代码生成规范》§2.1 拆成"工具 / 通用常驻 / 业务流程"三层——`SlotAllocator`、采样器键、`image_spec`、`mesh_convert` 这类不承载业务的工具下沉 `core`；`surface_cache.rs`（GI 表）搬回 `passes/gi`；`bcn` 烘焙与 `bcn_cache` 磁盘缓存搬进 `driver/assets` 并把可见性收窄到上传链；`bindless/frame_uniform/instance/light_store` 与 `images/pool` 留在 `resident`；`layout_registry` 与 `layout_contract_tests` 进与 `passes`/`resident` 平级的 `render/registry/`。本段放宽了"只搬不改"：允许改 import 路径、`mod` 声明、模块说明与可见性收窄，仍不改类型名、字段、方法体、文案、WGSL、布局与数据布局；不接管 `LightStore` 合并（11.5），也不搬 `render/ray_tracing` 求交器注册表。

**状态：✅ 收官（2026-12-10，分支 `goal/11.4`）**——11.4.2～11.4.6 按计划完成，11.4.7 判定线 1/2/3/5/6 实测通过、4（BRP 运行期 JSON）与 7（运行对照）按计划未测并已记录；分支 `goal/11.4` 已提交，待并回 `main`。

> **2026-12-04 追加：先做 device 范围执行。** 用户指令「执行 plan-execute 做 11.4 优化，范围限定在 `@device`」，故先按《[施工计划：device 结构重构](施工计划：device结构重构.md)》（2026-12-04 立案）把 `core/device/` 按低层设备服务重新归位；下表 resident/layout 任务（11.4.2～11.4.7）全部顺延到 device 范围收尾之后，本表暂不改动。device 计划独立成文、与本计划解耦，两者共用本目录记录与判定线口径。
>
> 注：本段 11.4.2 里「`slot_allocator.rs`、`sampler.rs` → `core/device/`」的旧描述，在 device 重构把 `core/device/memory/` 改名 `core/device/buffer/` 之后，「不并进 `core/device/memory/`」一句已过时（应读作不并进 `buffer/` 归类）；施工时以现役目录为准。
>
> **device 范围 ✅ 收官（2026-12-04，分支 `goal/11.4`）**——D1～D4 完成、判定线 1～6 全过、7 按设计未测（无行为变化）。新目录：`device/{barrier, context/{mod,init,debug}, buffer/{allocation,form}, transfer/{batch,block,image,uploader}}`。记录：[D1 transfer 拍平](11.4.D1-transfer拍平与块算术拆分.md) · [D2 memory 改名 buffer](11.4.D2-memory改名buffer与分组.md) · [D3 barrier 下沉](11.4.D3-barrier下沉修分层.md) · [D4 context 拆目录](11.4.D4-context拆目录.md) · [D5 判定线核销](11.4.D5-判定线核销与收尾.md)。下表 resident/layout 任务（11.4.2～11.4.7）仍待开工。

> **resident/layout ✅ 收官（2026-12-10，分支 `goal/11.4`）**——11.4.2～11.4.6 完成（工具下沉 `core`、GI 表回 `passes/gi/table.rs`、`bcn`/`bcn_cache` 进 `driver/assets` 且收窄 `pub(in crate::driver)`、登记清单进 `render/registry/`）；判定线 1/2/3/5/6 实测通过（`cargo test --lib` 216 passed、clippy 0 warnings、依赖分层四组 grep 全空），4（BRP `layout_contract` 运行期 JSON）与 7（运行对照）按计划未测。记录见下表。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.4.1 | 口径定稿、引用点复扫、可见性矩阵复核、基线记录（lib 测试通过数、clippy 告警数、BRP `layout_contract` JSON；当前静态清单 57 管线 / 33 set、契约测试 17 个） | [11.4.1-口径与依赖图](11.4.1-口径与依赖图.md)（已建） |
| 11.4.2 | 工具下沉：`slot_allocator.rs`、`sampler.rs` → `core/device/`，改 `core/device/mod.rs`、`render/mod.rs` 与 6 个 import 点 | [11.4.2-工具下沉core](11.4.2-工具下沉core.md)（已建） |
| 11.4.3 | 转换工具下沉：`image_spec.rs`、`mesh_convert.rs` → `core/asset/`，改引用点；`VERTEX_STRIDE`/`full_mip_chain` 收 `pub(crate)` | [11.4.3-转换工具下沉](11.4.3-转换工具下沉.md)（已建） |
| 11.4.4 | GI 表归位：`surface_cache.rs` → `passes/gi/table.rs`，改重出口与登记引用 | [11.4.4-GI表归位](11.4.4-GI表归位.md)（已建） |
| 11.4.5 | 资产上传业务：`bcn.rs`、`bcn_cache.rs` → `driver/assets/`，可见性收窄 `pub(in crate::driver)`，`render/mod.rs` 删七项重出口 | [11.4.5-资产上传业务搬入driver](11.4.5-资产上传业务搬入driver.md)（已建） |
| 11.4.6 | 登记清单归位：`layout_registry.rs` → `render/registry/mod.rs`，`layout_contract_tests.rs` → `render/registry/tests.rs`；订正各 `mod.rs` 目录表（补 `ray_tracing` 与 `registry`） | [11.4.6-登记清单归位](11.4.6-登记清单归位.md)（已建） |
| 11.4.7 | 判定线核销、三处状态同步与收尾 | [11.4.7-判定线核销](11.4.7-判定线核销.md)（已建） |

## 前置闸门

- **时序已就绪**：11.2、11.3 均于 2026-12-04 收官，原计划里"先 11.2、再本段、再 11.3"的待决（D4/D5）已关闭；本段可立即开工，之后接 11.5。
- 施工前先记录基线：`cargo test -p ash_renderer --lib` 通过数、`cargo clippy -p ash_renderer --all-targets` 告警数，以及 BRP `ash_renderer/layout_contract` 的完整 JSON（当前静态清单 `ALL_PIPELINES` 57 条 / `ALL_SETS` 33 条，以运行输出为准）。
- 计划 §6 的 D2 / D2' / D6 / D7 已在重新计划中定稿；11.4.1 只做复核，不重新论证。
- 计划 §6 **D1**：本段不接管 `LightStore` 合并（归 11.5）。
- `render/ray_tracing`（求交器注册表）不改位置，只在 `render/mod.rs` 目录表补一行。

## 判定线

草案见[施工计划 §4](施工计划：resident与layout结构优化.md#4-判定线草案)，共 7 条；核心是"依赖分层三向成立（core 不下取、render 不引 driver、encoding crate 只在 driver/assets）+ BRP 契约逐字段一致 + 缓存格式逐字节不变"。施工完成后逐条核销并入上表对应记录。

## 目标形态

```text
driver/                       ← 业务侧（资产上传）
├── assets/                   ← 新增：BCn 烘焙与磁盘缓存（可见性 pub(in crate::driver)）
│   ├── bcn.rs                ← 从 resident/assets 搬入
│   ├── bcn_cache.rs          ← 从 resident/assets 搬入
│   └── mod.rs
├── upload/                   ← 唯一消费者（prepare / scan / mod）
├── lifecycle.rs
├── render_loop/              （prepare/gi 等既有子模块不动）
└── …（diagnostics / drawlist / view / pacing / resize / ring / streaming 不动）

render/
├── registry/                 ← 新增：跨模块登记清单（与 passes/resident 平级）
│   ├── mod.rs                = 原 layout_registry.rs
│   └── tests.rs              = 原 layout_contract_tests.rs
├── core/
│   ├── asset/                ← 新增：bevy 资产 → 渲染器规格/字节的纯转换
│   │   ├── image_spec.rs     ← 从 resident/assets 搬入
│   │   ├── mesh_convert.rs   ← 从 resident/assets 搬入
│   │   └── mod.rs
│   └── device/
│       ├── slot_allocator.rs ← 从 resident 根搬入（纯 CPU 槽位账）
│       └── sampler.rs        ← 从 resident 根搬入（设备级采样器创建）
├── resident/                 ← 只留通用常驻表与通用资产驻留
│   ├── tables/{bindless_texture_table, frame_uniform_table, instance_table, light_store}.rs
│   └── assets/{images, pool}.rs
├── passes/gi/
│   └── table.rs              ← 从 resident/tables/surface_cache.rs 搬入
└── ray_tracing/              ← 不动：求交器注册表（BLAS/TLAS），本段只补目录表一行
```

## 材料清单

- 计划：[施工计划：resident 与 layout 结构优化](施工计划：resident与layout结构优化.md)（2026-12-04 立案；同日重新计划）。
- 规则正本：[代码生成规范](../../../../rules/代码生成规范.md) §2.1（按抽象层次与变化边界分组：共享基础设施只放确实跨组复用、不承载特定业务流程的能力；底层不反向依赖上层；跨组交互通过窄接口完成）。
- 相关背景：[11.1 GPUBuffer 封装](../11.1-GPUBuffer封装/README.md)（`core/device/memory/` 下的 `FrameRings`/`ResidentBuffer` 分类，本段的命名歧义来源）、[11.2 注释版本号清理](../11.2-注释版本号清理/README.md)（✅ 已收官）、[11.3 共享类型拆文件](../11.3-共享类型拆文件/README.md)（✅ 已收官；B 片与本段目标文件重叠，本段先做归位）。
