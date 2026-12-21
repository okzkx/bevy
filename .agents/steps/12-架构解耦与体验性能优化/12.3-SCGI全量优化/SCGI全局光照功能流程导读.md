# SCGI 全局光照功能流程导读（SCGI v2）

这篇导读面向准备上手或修改 `ash_renderer` 全局光照（GI）模块的开发者，讲清楚现行 **SCGI v2**（Surface Cache Global Illumination，表面缓存全局光照）为什么要这样拆、一帧里的计算顺序和显存同步规则是什么、四层代码怎么组织，以及想改某个具体效果该直接打开哪几个文件。

**核心判断：SCGI v2 围绕一条清晰的分工运转——世界空间的级联表面缓存负责长期积累和保存多跳间接光状态，而屏幕空间消费链只负责轻量读取缓存、做好时域稳像和边缘去噪，最后自然融进主画面。**

## 一、SCGI v2 解决了什么问题：五大核心改造

相比早期版本，步骤 12.3 的 SCGI v2 从显存布局到最终合成，彻底重做了五条关键链路：

### 1. 缓存全驻独显本地显存，按真实活跃块间接派发

旧版把部分大表放在 CPU 可见内存里，GPU 读起来容易卡在 PCIe 带宽上；而且辐射估计和空间滤波每帧都盲目派发整个 65,536 个槽位的线程池，哪怕场景里只用了几千个槽位也在空转。

SCGI v2 把全部大型表面缓存表常驻到显卡高速本地显存（`DEVICE_LOCAL`，总占用约 48～56 MiB）。每帧由 `eviction` 阶段顺手把所有存活的表面块（patch）收拢成一个紧密列表 `active_patches`，同时把精确的线程组数量写进 `dispatch_args`。紧接着的 `estimation`（辐射估计）和 `spatial_filter`（空间滤波）全部改用 `vkCmdDispatchIndirect`（间接计算派发，让 GPU 自己读显存里的实际数量来开线程），彻底消灭了带宽瓶颈和满池空转。

### 2. 数学和物理底座纠偏，不再跳变、振铃或过曝溢出

![SCGI 表面缓存多跳间接光照形成原理](../../../docs/笔记/_assets/scgi-multibounce-irradiance.png)

- **消除斜面方向跳变**：旧版按正负 X/Y/Z 六个坐标轴把法线分桶，斜面上的表面块很容易在相邻桶之间来回跳动。v2 改用带正交旋转的八面体 16 桶映射，把三维法线平滑映射到二维再切分方向，彻底消除了斜面翻跳。
- **能量守恒且不发黑圈**：半球采样改用余弦加权分布，球谐函数（SH，把四面八方的光照压成少数几个系数来存的数学工具）采用零振铃权重（`a = b = 0.6`），严格满足漫反射能量守恒公式：

  $$E = \pi L$$

  既不会能量凭空变亮，也不会在亮斑周围出现发黑的振铃波纹。
- **天空与阴影采样大幅减负**：射线打到天空时，直接采一次预过滤好的 IBL 立方体贴图（cubemap 的 mip 1 层），替换原来昂贵的 16 步天空光线步进（raymarch）；计算太阳直接光遮挡时，直接发射 1 条硬件光追阴影射线（1-hit shadow ray），不再去读级联阴影图（CSM），避免了阴影级联交界处的跳变。
- **预曝光域防止户外高亮溢出**：真实晴天阳光照度动辄达到 100,000 lx，远超半精度浮点（FP16，最大约 65,504）的上限，直接存储会溢出成纯白块。v2 在写进缓存前统一乘以 `0.01` 缩进安全数值域，合成阶段读出后再乘回 `100.0`。

### 3. 收敛更快、不闪方块，并用 24 帧真收敛安全冻结替代旧 `ScreenOnly`

- **从双层慢平滑改为单层稳态滞后**：旧版两层指数移动平均（EMA，按权重把新旧帧慢慢混在一起）响应慢，还容易被偶发高亮噪点反过来击穿。v2 改为单层亮度标量时域混合：稳态下锁定高权重 `GI_CALM_HYSTERESIS = 0.988`，稳稳压住单帧随机火点，彻底解决表面体素方块闪烁。
- **光照突变时自动提速 16 帧**：太阳或灯光一变，CPU 立刻打开一个持续 16 帧的衰减式加速窗口（`lighting_boost` 从 16 倒数回 0），短暂放宽混合权重，让新光照在十几帧内迅速收敛。
- **三档主动轮转替代 11.8 的 `ScreenOnly`**：彻底放弃步骤 11.8 后期较为脆弱的 `ScreenOnly` 模式，改为一套统一节奏——**刚分配的新槽位和光照突变帧必定重估 + 稳态下按 `1 / stride` 分批轮转更新 + 场景和光照真正静止收敛满 24 帧后安全冻结**（冻结帧几乎零开销，约 `0.003 ms`）。

### 4. 2D 8×8 全彩屏幕消费链：先稳像，再去噪，锐边兜底

![SCGI 屏幕消费链：先稳像，再去噪，锐边上采样](../../../docs/笔记/_assets/scgi-screen-chain.png)

世界空间缓存画到屏幕上之前，还要经过一条 1/4 分辨率的轻量清理链：

1. **统一反投影引导（`screen_guide`）**：在 1/4 分辨率下一次性算好像素的世界坐标、深度和法线，供后面几个步骤共用，避免重复计算。
2. **全彩一阶球谐查表（`screen_gather` v2）**：用 3 张 `RGBA8_UNORM` 贴图完整恢复带方向的彩色 RGB 一阶球谐（L1），让不同朝向的反弹光都能保留各自色温。
3. **去噪前的独立时域稳像（`screen_temporal`）**：在空间模糊之前先做一遍轻量 SVGF（时空方差引导滤波）时域重投影——稳态混合比例 `alpha = 0.10`，配合 3×3 邻域的 `3.0σ` 方差钳位，既能稳住噪点又不会在镜头移动时拉出长残影。
4. **空间去噪与锐边上采样（`denoise` → `upsample`）**：双边上采样回全分辨率时，专门针对锐利边缘和 90° 倒角增加了“最近前景像素兜底”，消灭了边缘渗入的亮蓝光晕和 1 像素孤立白点。

### 5. 真实感合成与统一控制面

- **不扩容 UBO 传入融合参数**：直接复用主帧 UBO 里原本空闲的 `frame.scgi[1..3]` 三个浮点数，把 GI 强度 `gi_intensity` 和基于 Lagarde 公式的间接高光遮蔽参数传进延迟合成着色器（防止暗角里的金属反射发假发亮），同时把近处微遮蔽 `micro_ao` 的权重调顺到 `0.35`。
- **BRP 与 UI 彻底同源**：7 个 BRP 远程接口和 egui 的 GI 面板共用唯一的参数范围常量 `GI_PARAM_RANGES`，并异步读取同一份 160 字节的帧槽统计快照。

## 二、一帧之内的数据流与同步时序

下面这张时序图展示了 CPU 调度器与 5 个 GPU 阶段（含 `GpuTimer` 时间戳区间 `T4 → T15 → T16 → T17 → T5`）如何接力跑完一帧：

```mermaid
sequenceDiagram
    participant CPU as CPU 调度<br/>(scheduler.rs)
    participant Prep as ① world_prep<br/>(T4→T15)
    participant Est as ② estimate<br/>(T15→T16)
    participant Flt as ③ world_filter<br/>(T16→T17)
    participant Scr as ④ screen<br/>(T17→T5)
    participant Comp as ⑤ gbuffer_composite

    CPU->>CPU: on_slot_ready(slot) 读取 160B 异步快照<br/>step_gi_gate 判定活跃或冻结 + lighting_boost(16..0)<br/>plan_estimation_budget(含预热预算)
    alt 静态收敛冻结 (frozen = true)
        CPU-->>Comp: 跳过全部 GI 计算派发 (约 0.003 ms)<br/>继续绑定最近写入的 scgi_irradiance[last]
    else 活跃轮转帧
        CPU->>Prep: scrolling → defrag(按需压紧)<br/>→ eviction(建 active_patches 与 dispatch_args)<br/>→ patch_alloc(反遮挡读 hist[prev])<br/>→ emissive(事件驱动并行) → light_sampling(聚光圆锥)
        Prep->>Est: 存储屏障 + Indirect 屏障
        Est->>Est: estimation(Indirect，IBL 天空 + 1-hit 影线 + MIS + 二跳)<br/>→ bounce_alloc(全级联有界 rank≤2)
        Est->>Flt: 存储屏障
        Flt->>Flt: spatial_filter(Indirect，同级联切平面几何权重)<br/>(temporal_filter 默认关，0 次派发)
        Flt->>Scr: 存储屏障
        Scr->>Scr: screen_guide(1/4) → screen_gather v2(3×RGB L1)<br/>→ screen_temporal(写入未去噪的清晰 hist[curr])<br/>→ denoise×N(tmp0↔tmp1) → upsample(写入 irradiance[slot])
        Scr->>Comp: Image 布局屏障 (GENERAL → SHADER_READ_ONLY)
        Comp->>Comp: 读 scgi_irradiance[slot] + frame.scgi<br/>替换漫反射 + gi_intensity + micro_ao + Lagarde 高光遮蔽
    end
```

### 跨帧运行必须守住的四条底线

理解下面四条规则，改 GI 代码时才不容易踩出闪烁、撕裂或并发读写冲突的坑：

1. **输出双缓冲，历史按活跃帧号奇偶交替**：全分辨率输出贴图 `irradiance[0..1]` 跟着并发帧槽（`MAX_FRAMES_IN_FLIGHT = 2`）做双缓冲，防止本帧正在写的贴图覆盖上一帧还没合成完的画面；而 1/4 分辨率的历史贴图 `hist[0..1]` 与引导贴图 `guide[0..1]` 则按「真正跑过 GI 的活跃帧号」奇偶交替（`gi_frame_index & 1`），冻结帧不递增这个编号。因此无论静止冻结了多久，一解冻就能准确命中冻结前的上一帧有效历史。
2. **历史贴图只存去噪前的清晰画面**：空间去噪 `denoise` 只在两张临时贴图 `tmp0 ↔ tmp1` 之间来回读写，绝不回写到 `hist[curr]`。这样下一帧的时域稳像（`screen_temporal`）以及新表面块借用历史赋初值（`patch_alloc`）时，读到的永远是未经空间模糊糊化的锐利 1/4 历史。
3. **16 套描述符路由启动预写，帧循环零更新**：`ScgiTargets` 在创建和窗口 resize 时就一次性写好 16 个 `ScgiRoute` 描述符集（覆盖 2 组历史奇偶 × 8 种读写路由组合），渲染循环里只管按需切换绑定，每帧零次 `vkUpdateDescriptorSets`，也杜绝了描述符正在被 GPU 使用时又被 CPU 改写的并发竞态。
4. **关闭开关时与纯 IBL 基线逐字节一致**：只要 `gi.enabled == false` 或 `gi.scgi == false`，帧常量 `frame.scgi.x` 就是 `0`，延迟合成着色器整段跳过 GI 漫反射替换和间接高光遮蔽，画面输出与关闭 GI 的纯 IBL 基线逐字节完全一致。

## 三、四层模块结构与改码速查表

`ash_renderer/src/render/passes/gi/` 严格按 **`config` → `resources` → `passes` → `port`** 四层拆分，从原来 4 个上千行的大文件拆成 29 个职责单一的核心源码文件（加上配套测试文件共 32 个 `.rs` 文件），每个文件都控制在 600 行以内（最大的调度器 `scheduler.rs` 为 598 行），`render/mod.rs` 对外重出口也收拢到 10 个符号：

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

想改某项具体能力时，直接按下面这张表找文件：

| 你想调整什么 | 直接打开这些文件 |
| --- | --- |
| 新增或调整 GI 参数、合法范围或四档画质预设 | `passes/gi/config/settings.rs`、`passes/gi/config/quality.rs`、`passes/gi/port/commands.rs`、`overlay/tool_window/gi.rs` |
| 调整户外自动扩展级联范围、格子滚动或 16 桶方向映射 | `passes/gi/config/volume.rs`、`shaders/common/octahedral.wgsl`、`shaders/common/gi_cell.wgsl` |
| 调整射线预算、轮转步长或 24 帧静止冻结条件 | `passes/gi/config/gate.rs`、`passes/gi/passes/scheduler.rs` |
| 修改辐射估计、多跳反弹策略或稳态滞后权重 | `shaders/scene/gi/estimation.wgsl`、`shaders/scene/gi/bounce_alloc.wgsl`、`shaders/scene/gi/spatial_filter.wgsl` |
| 修改 1/4 分辨率引导、时域稳像、去噪或锐边上采样 | `shaders/scene/gi/screen_guide.wgsl`、`screen_gather.wgsl`、`screen_temporal.wgsl`、`denoise.wgsl`、`upsample.wgsl`、`passes/gi/resources/targets.rs` |
| 修改最终合成融合、Lagarde 高光遮蔽或 `micro_ao` | `shaders/scene/gbuffer/gbuffer_composite.wgsl`、`driver/render_loop/draw_frame.rs` |

## 四、12.3 全量代码改动汇总

步骤 12.3 的 `goal/12.3` 分支（起点 `main@888bf3b22`）覆盖 `12.3.0`～`12.3.8` 九段全量重构及收官后的体素方块闪烁专项加固：

- **着色器重写（共 30 个 WGSL 文件，其中新增 4 个）**：
  - **新增**：`shaders/common/raytracing_alpha.wgsl`、`shaders/scene/gi/emissive_plan.wgsl`、`shaders/scene/gi/screen_guide.wgsl`、`shaders/scene/gi/screen_temporal.wgsl`。
  - **重点重写**：`shaders/common/` 下的 `octahedral.wgsl`、`gi_cell.wgsl`、`gi_compression.wgsl`、`gi_lookup.wgsl`、`gi_sampling.wgsl`；`shaders/scene/gi/` 下的 `eviction.wgsl`、`defrag.wgsl`、`patch_alloc.wgsl`、`emissive_build.wgsl`、`light_sampling.wgsl`、`estimation.wgsl`、`bounce_alloc.wgsl`、`spatial_filter.wgsl`、`screen_gather.wgsl`、`denoise.wgsl`、`upsample.wgsl`；以及 `shaders/scene/ray_tracing/tlas_build.wgsl`、`shaders/scene/gbuffer/gbuffer_composite.wgsl`。
- **Rust 渲染层四层重构**：
  - 拆除原先臃肿的旧文件：`passes/gi/mod.rs`（2,296 行）、`gi_port.rs`（1,449 行）、`table.rs`（1,069 行）、`screen_gather.rs`（1,007 行）、`volume.rs`（550 行）、`estimation.rs`（379 行）、`filtering.rs`（176 行），以及旧的 `driver/render_loop/prepare/gi.rs`（599 行）。
  - 建起 `config/`、`resources/`、`passes/`、`port/` 四层结构；同步升级 `render/stats/perf_ledger.rs` 支持 18 位 5 段 `GpuTimer` 计时（后续在步骤 12.4/13 进一步扩充到 24 位），在 `render/core/record/compute.rs` 补齐 `ComputeHandles::record_grid` 与 `dispatch_indirect`，在 `render/passes/ray_tracing/resources/tlas.rs` 实现场景静止跳过 TLAS 重建，完善 64 字节聚光灯 `LightRecord`，并改造 `overlay/tool_window/gi.rs` 与控制面彻底同源。
- **自动化回归脚本整理**：更新 `tools/gi_test.py`、`tools/gi_gather_test.py` 和 `tools/ray_tracing_test.py` 的时间性基线隔离逻辑，顺手消除了 `overlay/framework/paint.rs` 里的 1 处预存 clippy 告警。
