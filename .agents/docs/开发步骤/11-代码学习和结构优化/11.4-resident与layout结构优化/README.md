# 11.4 resident 与 layout 结构优化（任务面板）

> 2026-12-04 立案，⬜ 未开工。施工依据：[施工计划：resident 与 layout 结构优化](施工计划：resident与layout结构优化.md)（2026-12-04 立案；同日按用户裁定放宽 D3 后重写范围）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把 `render/resident` 按《代码生成规范》§2.1 拆成"工具 / 通用常驻 / 业务流程"三层——`SlotAllocator`、采样器键、`image_spec`、`mesh_convert` 这类不承载业务的工具下沉 `core`；`surface_cache.rs`（GI 表）搬回 `passes/gi`；`bcn` 烘焙与 `bcn_cache` 磁盘缓存搬进 `driver/assets` 并把可见性收窄到上传链；`bindless/frame_uniform/light_store/images/pool` 留在 `resident`；`layout_registry` 与 `layout_contract_tests` 进与 `passes`/`resident` 平级的 `render/registry/`。本段放宽了"只搬不改"：允许改 import 路径、`mod` 声明、模块说明与可见性收窄，仍不改类型名、字段、方法体、文案、WGSL、布局与数据布局。

**状态：⬜ 已立案（2026-12-04 用户增补）**——未施工，判定线尚未开始，下表任务全为待办。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.4.1 | 口径定稿、引用点复扫、基线记录（lib 测试通过数、clippy 告警数、BRP `layout_contract` JSON） | 开工时建 `11.4.1-口径与依赖图.md` |
| 11.4.2 | 工具下沉：`slot_allocator.rs`、`sampler.rs` → `core/device/`，改 6 个 import 点 | 开工时建 `11.4.2-工具下沉core.md` |
| 11.4.3 | 转换工具下沉：`image_spec.rs`、`mesh_convert.rs` → `core/asset/`，改引用点 | 开工时建 `11.4.3-转换工具下沉.md` |
| 11.4.4 | GI 表归位：`surface_cache.rs` → `passes/gi/table.rs`，改重出口与登记引用 | 开工时建 `11.4.4-GI表归位.md` |
| 11.4.5 | 资产上传业务：`bcn.rs`、`bcn_cache.rs` → `driver/assets/`，可见性收窄 `pub(in crate::driver)`，`render/mod.rs` 删七项重出口 | 开工时建 `11.4.5-资产上传业务搬入driver.md` |
| 11.4.6 | 登记清单归位：`layout_registry.rs` → `render/registry/mod.rs`，`layout_contract_tests.rs` → `render/registry/tests.rs` | 开工时建 `11.4.6-登记清单归位.md` |
| 11.4.7 | 判定线核销、三处状态同步与收尾 | 开工时建 `11.4.7-判定线核销.md` |

## 前置闸门

- 施工前先记录基线：`cargo test -p ash_renderer --lib` 通过数、`cargo clippy -p ash_renderer --all-targets` 告警数，以及 BRP `ash_renderer/layout_contract` 的完整 JSON（`sets` 33 条 / `pipelines` 59 条）。
- 计划 §6 **D1（与 11.3 计划的"11.4"撞号）** 已处理：11.3 计划 §6-D0 与 11.3 段 README 改指"另立段（编号待定）"，本段不接管 `LightStore` 合并。
- 计划 §6 **D2 / D2'（新路径命名）** 在 11.4.1 定死后再动 `git mv`。
- 计划 §6 **D7（可见性收窄边界）** 在 11.4.5 前定死，避免分两轮改可见性。
- 与 11.2 / 11.3 的时序见计划 §6-D4、§6-D5；默认**先收官 11.2，再本段，再 11.3**。

## 判定线

草案见[施工计划 §4](施工计划：resident与layout结构优化.md#4-判定线草案)，共 7 条；核心是"依赖分层三向成立（core 不下取、render 不引 driver、encoding crate 只在 driver/assets）+ BRP 契约逐字段一致 + 缓存格式逐字节不变"。施工完成后逐条核销并入上表对应记录。

## 目标形态

```text
driver/                       ← 业务侧（资产上传）
├── assets/                   ← 新增：BCn 烘焙与磁盘缓存（可见性 pub(in crate::driver)）
│   ├── bcn.rs                ← 从 resident/assets 搬入
│   └── bcn_cache.rs          ← 从 resident/assets 搬入
├── host/
└── upload.rs

render/
├── registry/                 ← 新增：跨模块登记清单（与 passes/resident 平级）
│   ├── mod.rs                = 原 layout_registry.rs
│   └── tests.rs              = 原 layout_contract_tests.rs
├── core/
│   ├── asset/                ← 新增：bevy 资产 → 渲染器规格/字节的纯转换
│   │   ├── image_spec.rs     ← 从 resident/assets 搬入
│   │   └── mesh_convert.rs   ← 从 resident/assets 搬入
│   └── device/
│       ├── slot_allocator.rs ← 从 resident 根搬入（纯 CPU 槽位账）
│       └── sampler.rs        ← 从 resident 根搬入（设备级采样器创建）
├── resident/                 ← 只留通用常驻表与通用资产驻留
│   ├── tables/{bindless_texture_table, frame_uniform_table, light_store}.rs
│   └── assets/{images, pool}.rs
└── passes/gi/
    └── table.rs              ← 从 resident/tables/surface_cache.rs 搬入
```

## 材料清单

- 计划：[施工计划：resident 与 layout 结构优化](施工计划：resident与layout结构优化.md)（2026-12-04 立案）。
- 规则正本：[代码生成规范](../../../../rules/代码生成规范.md) §2.1（按抽象层次与变化边界分组：共享基础设施只放确实跨组复用、不承载特定业务流程的能力；底层不反向依赖上层；跨组交互通过窄接口完成）。
- 相关背景：[11.1 GPUBuffer 封装](../11.1-GPUBuffer封装/README.md)（`core/device/memory/` 下的 `FrameRings`/`ResidentBuffer` 分类，本段的命名歧义来源）、[11.2 注释版本号清理](../11.2-注释版本号清理/README.md)（同批 `.rs`，注意时序）、[11.3 共享类型拆文件](../11.3-共享类型拆文件/README.md)（B 片与本段目标文件重叠）。
