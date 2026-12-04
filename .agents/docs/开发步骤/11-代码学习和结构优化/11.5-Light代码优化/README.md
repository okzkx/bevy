# 11.5 Light 代码优化（任务面板）

> 2026-12-04 立案，✅ 收官（2026-12-04）。施工依据：[施工计划：Light 代码优化](施工计划：Light代码优化.md)（2026-12-04 立案）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把光源从"一个只占 b1 的存储类 + 一张 cluster 表 + 三个各自持有它的帧侧单元"收敛成"一张光源表自持全部字段、帧侧只有一份录入入口"——`LightStore` 合成进 `LightClusterTable` 当私有字段，记录契约 `LightRecord` 与常量拆成独立文件 `light_record.rs`（供 `passes/gi` 与三个 WGSL 共用），删掉 `ring_buffer` 外露句柄与 `LightClusterTable::new`/`rebuild` 的 `light_buffers` 形参，GI 与 BRP 改走 `spawn_light`/`write_light_dirty` 一类转发方法。本段为 11.3 计划 §6-D0 预留的"另立段"给出正式编号；不改 WGSL、`LightRecord` 64B 布局、BRP 方法名与渲染结果，也不接管方向光上分簇。

**状态：✅ 收官（2026-12-04）**——判定线①～⑥ 全过，⑦运行期读数无运行实例未测（已记录）。下表任务均已完成。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.5.1 | 口径落地（D1 拆出 `light_record.rs` / D2 转发命名已拍板）、引用点复扫、基线记录 | [11.5.1-口径与引用点](11.5.1-口径与引用点.md) |
| 11.5.2 | `LightStore` 成为 `LightClusterTable` 私有字段，b1 句柄收进 `create_resources`，`new`/`rebuild` 删 `light_buffers` 形参 | [11.5.2-字段合并](11.5.2-字段合并.md) |
| 11.5.3 | 转发方法与帧侧收口：`ClusterInput` 两 `ResMut` 收一个，`resize_gate` 与 `init` 删外露句柄 | [11.5.3-帧侧收口](11.5.3-帧侧收口.md) |
| 11.5.4 | GI 与 BRP 改走转发：`prepare_gi` 形参、四个 BRP 方法签名、`render/mod.rs` 重出口裁剪 | [11.5.4-GI与BRP改走转发](11.5.4-GI与BRP改走转发.md) |
| 11.5.5 | 判定线核销、三处状态同步与收尾 | [11.5.5-判定线核销](11.5.5-判定线核销.md) |

## 前置闸门

- **必须等 11.4 收官**：本段依赖 `resident/tables` 的归位结果与 `passes/lighting` 的既有形态；若 11.4 尚未落地，先做 11.4。
- 与 11.3 的时序见计划 §6-D5；默认**11.2 → 11.4 → 11.3 → 11.5**。
- 施工前先记录基线：`cargo test -p ash_renderer --lib` 通过数与 `light_store` 的 6 个测试名、`cargo clippy` 告警数，以及 BRP `light_stats` / `cluster_census` 的 JSON。
- 计划 §6 **D1 / D2 已于 2026-12-04 用户拍板**：`light_record.rs` 单独成文件（`LightRecord` + `LIGHT_*` 常量），转发方法用 `spawn_light` / `write_light_dirty` 一类前缀命名；11.5.1 只把它们落成逐项清单。
- 计划 §6 **D3（`ring_buffer` 去留）** 在 11.5.2 前定死；默认零命中即删。

## 判定线

草案见[施工计划 §4](施工计划：Light代码优化.md#4-判定线草案)，共 7 条；核心是"**b1 托管权内收**（`ring_buffer` 零外部命中、`new`/`rebuild` 不再收 buffer 数组）+ **数据布局逐字节不变** + **BRP 契约逐字段不变**"。施工完成后逐条核销并入上表对应记录。

## 目标形态

```text
render/passes/lighting/
├── cluster.rs            ← LightClusterTable（b0..b3 全自持，lights 私有字段）
├── light_record.rs       ← LightRecord + LIGHT_* 常量（被 passes/gi 与三个 WGSL 消费）
└── light_store.rs        ← LightStore + LightLedger（不再外露 ring_buffer）

driver/host/
├── init.rs               ← 只注册 LightClusterTable 一个资源
├── frame/cluster.rs      ← ClusterInput { clusters, build_pass }
├── frame/gi.rs           ← prepare_gi 收 &LightClusterTable
└── frame/resize_gate.rs  ← cluster.clusters.rebuild(ctx, extent)

remote/features/cluster.rs ← 四个 BRP 方法改 ResMut<LightClusterTable>，JSON 不变
```

```mermaid
graph TD
    subgraph 现在
        A1[LightStore 资源] -->|ring_buffer 外传 buffer 数组| B1[LightClusterTable]
        C1[ClusterInput<br/>两个 ResMut] --> A1
        C1 --> B1
        R1[resize_gate] -->|外取 b1 句柄| A1
    end
    subgraph 目标
        B2[LightClusterTable<br/>b0/b1/b2/b3 自持<br/>lights 私有字段] --> A2[LightStore<br/>仅内部可见]
        C2[ClusterInput<br/>一个 ResMut] --> B2
        G2[prepare_gi / 四个 BRP 方法] -->|转发方法| B2
    end
```

## 材料清单

- 计划：[施工计划：Light 代码优化](施工计划：Light代码优化.md)（2026-12-04 立案）。
- 规则正本：`ash_renderer/src/render/core/binding/table.rs`（`Table` = 一个描述符集；只占一个 binding 的类型是字段不是表）。
- 相关背景：[11.3 共享类型拆文件](../11.3-共享类型拆文件/README.md)（§6-D0 把本段预留为"另立段"，现已定为 11.5）、[11.4 resident 与 layout 结构优化](../11.4-resident与layout结构优化/README.md)（`resident/tables` 归位与本段的前置）、[11.1 GPUBuffer 封装](../11.1-GPUBuffer封装/README.md)（`FrameRings` 分类）。
