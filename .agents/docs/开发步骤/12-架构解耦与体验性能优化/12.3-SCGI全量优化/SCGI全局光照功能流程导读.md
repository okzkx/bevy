# SCGI 全局光照功能流程导读（SCGI v2）

> 对应施工段：`12.3 SCGI 全量优化`（分支 `goal/12.3`，起点 `main@888bf3b22`，覆盖 `12.3.0`～`12.3.8`）。
> 面向读者：希望快速掌握 `ash_renderer` 现役 SCGI v2 整帧运行流、四层代码组织、关键不变量与改码入口的开发者。

## 一、核心设计思想：为什么这样拆

SCGI v2 围绕一条核心不变式展开：**世界空间级联表面缓存保存所有多跳间接辐照度状态，屏幕消费链只负责轻量读取、稳像并融合进主画面**。相比旧实现，v2 在五条关键链路上完成了彻底重构：

1. **全量 `DEVICE_LOCAL` + GPU-Driven Indirect**：全部大型表面缓存表常驻独显显存（~48–56 MiB），`eviction` 每帧构建紧凑 `active_patches` 并写入 `dispatch_args`，`estimation` 与 `spatial_filter` 走 `vkCmdDispatchIndirect` 按真实活跃槽派发，消灭 PCIe 读瓶颈与满池 65,536 空转。
2. **数学与物理底座归正**：正交旋转八面体 16 桶消除六轴翻跳；余弦加权半球采样 + 零振铃 SH（`a=b=0.6`）守恒 `E = πL`；IBL cubemap mip 1 替代 16 步天空 raymarch；1-hit 硬件阴影射线取代 CSM；预曝光域（`×0.01 / ×100.0`）杜绝 100,000 lx 户外 FP16 溢出。
3. **快收敛 + 零方块闪烁主动轮转**：取消双层慢 EMA，改为单层亮度标量时域混合（稳态锁定 `GI_CALM_HYSTERESIS = 0.988` 杜绝单帧火点反向击穿滞后）+ CPU 16 帧衰减式光照响应窗口；废弃脆性 11.8 `ScreenOnly`，以「新槽/瞬态必估 + 稳态 `1/stride` 轮转 + 24 帧真收敛安全冻结」取代。
4. **2D `8×8` 全彩屏幕消费链**：1/4 分辨率 Guide Pass 一次性反投影；3×`RGBA8_UNORM` 恢复全彩 RGB L1；空间去噪前独立运行 1/4 SVGF-lite 时域重投影（稳态 `alpha = 0.10`，`3.0σ` 3×3 邻域方差钳位）；全分辨率上采样增加锐边/90° 倒角最近前景兜底消灭亮蓝光晕与 1 px 白点。
5. **真实感合成与控制面同源**：零扩容复用 `frame.scgi[1..3]` 传入 `gi_intensity` 与 Lagarde 间接高光遮蔽（D6），理顺 `micro_ao` 权重至 `0.35`；BRP 7 方法与 egui 面板共用唯一范围真源 `GI_PARAM_RANGES` 与 160B 帧槽异步读回快照。

## 二、整帧数据流与同步时序

```mermaid
sequenceDiagram
    participant CPU as CPU 调度<br/>(scheduler.rs)
    participant Prep as ① world_prep<br/>(T4→T15)
    participant Est as ② estimate<br/>(T15→T16)
    participant Flt as ③ world_filter<br/>(T16→T17)
    participant Scr as ④ screen<br/>(T17→T5)
    participant Comp as ⑤ gbuffer_composite

    CPU->>CPU: on_slot_ready(slot) 收割 160B 异步快照<br/>step_gi_gate 判定活跃/冻结 + lighting_boost(16..0)<br/>plan_estimation_budget(含 warmup)
    alt 静态收敛冻结 (frozen = true)
        CPU-->>Comp: 跳过全部 GI dispatch (0.003 ms)<br/>绑定最近写入槽 scgi_irradiance[last]
    else 活跃轮转帧
        CPU->>Prep: scrolling → eviction(建 active_patches + dispatch_args)<br/>→ defrag×3 → patch_alloc(反遮挡读 hist[prev])<br/>→ emissive(事件驱动并行) → light_sampling(聚光圆锥)
        Prep->>Est: 存储 + Indirect 屏障
        Est->>Est: estimation(Indirect, IBL 天空 + 1-hit 影线 + MIS + 二跳)<br/>→ bounce_alloc(全级联有界 rank≤2)
        Est->>Flt: 存储屏障
        Flt->>Flt: spatial_filter(Indirect, 同级联切平面几何权重)<br/>(temporal_filter 默认关，0 dispatch)
        Flt->>Scr: 存储屏障
        Scr->>Scr: screen_guide(1/4) → screen_gather v2(3×RGB L1)<br/>→ screen_temporal(写纯净 hist[curr])<br/>→ denoise×N(tmp0↔tmp1) → upsample(写 irradiance[slot])
        Scr->>Comp: Image 布局屏障 (GENERAL → SHADER_READ_ONLY)
        Comp->>Comp: 读 scgi_irradiance[slot] + frame.scgi<br/>漫反射替换 + gi_intensity + micro_ao + Lagarde 高光遮蔽
    end
```

### 关键跨帧与内存不变量

- **帧槽隔离（F33 闭环）**：全分辨率输出 `irradiance[0..1]` 按 `MAX_FRAMES_IN_FLIGHT = 2` 双缓冲；`hist[0..1]` 与 `guide[0..1]` 按 GI 活跃帧奇偶 `gi_frame_index & 1` 乒乓（冻结帧不递增奇偶），保证冻结任意帧后解冻仍精准命中上一活跃帧历史。
- **纯净历史不变量**：`denoise` 仅在 `tmp0 ↔ tmp1` 之间乒乓、绝不回写 `hist[curr]`，因此 `screen_temporal` 与下一帧 `patch_alloc::history_seed` 永远消费未经空间去噪糊化的锐利 1/4 历史。
- **16 静态路由零更新**：`ScgiTargets` 在创建与 resize 时一次性预写 16 个 `ScgiRoute` 描述符集（覆盖 2 组历史奇偶 × 8 种读写路由），帧循环零 `vkUpdateDescriptorSets`、零别名竞态。
- **关态逐字节回退**：`gi.enabled == false` 或 `gi.scgi == false` 时，`frame.scgi.x == 0`，合成端整段跳过替换与高光遮蔽，输出与纯 IBL 基线逐字节一致。

## 三、四层模块布局与改码入口

`ash_renderer/src/render/passes/gi/` 按 **config → resources → passes → port** 严格分层，29 个 Rust 文件全部 `< 600` 行（最大 `scheduler.rs` 598 行），`render/mod.rs` 对外重出口收口至 10 个：

```mermaid
flowchart TD
    Entry["gi_gpu.rs<br/>GiStage / GiGpu / GiUiSnapshot"] --> Cfg["config/<br/>settings · quality · gate · volume"]
    Entry --> Res["resources/<br/>table_schema · table · uniforms<br/>targets · targets_io · pipelines"]
    Entry --> Pass["passes/<br/>scheduler · frame_draw · world_prep<br/>emissive · estimation · world_filter<br/>screen_chain · debug_view"]
    Entry --> Port["port/<br/>commands · stats · census · estimate_probe"]
    Pass --> Res
    Pass --> Cfg
    Port --> Res
    Port --> Cfg
    Res --> Cfg
```

| 想改什么 | 直接打开的文件 |
|---|---|
| 新增/调整 GI 参数、合法范围或四档预设 | `passes/gi/config/settings.rs`、`quality.rs`、`port/commands.rs`、`overlay/tool_window/gi.rs` |
| 调整户外自动扩展级联或滚动/桶映射 | `passes/gi/config/volume.rs`、`shaders/common/{octahedral,gi_cell}.wgsl` |
| 调整射线预算、轮转分母或冻结门控 | `passes/gi/config/gate.rs`、`passes/gi/passes/scheduler.rs` |
| 修改辐射估计、多跳策略或收敛滞后 | `shaders/scene/gi/{estimation,bounce_alloc,spatial_filter}.wgsl` |
| 修改 1/4 屏幕稳像、去噪或上采样兜底 | `shaders/scene/gi/{screen_guide,screen_gather,screen_temporal,denoise,upsample}.wgsl`、`passes/gi/resources/targets.rs` |
| 修改合成融合、高光遮蔽或 `micro_ao` | `shaders/scene/gbuffer/gbuffer_composite.wgsl`、`driver/render_loop/draw_frame.rs` |

## 四、全量代码改动汇总（`goal/12.3`）

本分支覆盖 `12.3.0`～`12.3.8` 九段重构与收官后表面体素方块闪烁专项加固（业务代码 + 回归脚本 + 阶段记录与知识笔记）：

- **着色器重写（30 个 WGSL 文件，含新增 4 个）**：
  - 新增：`raytracing_alpha.wgsl`、`emissive_plan.wgsl`、`screen_guide.wgsl`、`screen_temporal.wgsl`；
  - 重点重写：`octahedral.wgsl`、`gi_cell.wgsl`、`gi_compression.wgsl`、`gi_lookup.wgsl`、`gi_sampling.wgsl`、`eviction.wgsl`、`defrag.wgsl`、`patch_alloc.wgsl`、`emissive_build.wgsl`、`light_sampling.wgsl`、`estimation.wgsl`、`bounce_alloc.wgsl`、`spatial_filter.wgsl`、`screen_gather.wgsl`、`denoise.wgsl`、`upsample.wgsl`、`tlas_build.wgsl`、`gbuffer_composite.wgsl`。
- **Rust 渲染层四层重构（拆除旧 4 个千行巨文件，拆分为 29 个职责单一文件）**：
  - 拆除旧 `passes/gi/{mod.rs(2296), gi_port.rs(1449), table.rs(1069), screen_gather.rs(1007), volume.rs(550), estimation.rs(379), filtering.rs(176)}` 及旧 `driver/render_loop/prepare/gi.rs(599)`；
  - 落地 `config/`、`resources/`、`passes/`、`port/` 四层模块与 18 位 5 段 `GpuTimer`（`perf_ledger.rs`）、`ComputeHandles::record_grid` + `dispatch_indirect`（`record/compute.rs`）、静态跳过 TLAS（`ray_tracing/tlas.rs`）、64B 聚光灯 `LightRecord`、egui 面板同源改造（`overlay/tool_window/gi.rs`）。
- **回归脚本收口**：更新 `tools/{gi_test,gi_gather_test,ray_tracing_test}.py` 的时间性后段基线隔离，消除 `overlay/framework/paint.rs` 1 处预存 clippy 告警。
