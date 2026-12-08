# 施工计划：SCGI 静态/收敛跳过（11.8）

**状态：🔄 扩段中（11.8.1–11.8.4 已于 2026-12-07 收官；2026-12-08 按用户口径扩展为「按画面变化粒度分档更新」，新增 11.8.5–11.8.8）**。已收官部分记录见 [11.8.1](11.8.1-口径与计时基线.md) / [11.8.2](11.8.2-门控状态与信号.md) / [11.8.3](11.8.3-跳过与周期刷新.md) / [11.8.4](11.8.4-判定线核销.md)；新增部分待开工。任务面板见 [段 README](README.md)。

> **口径与行号时效（2026-12-07 施工）**：本文 §1.2 的性能数字来自立案时的 Emerald 场景快照，**在当前默认 Sponza 场景不复现**；§1.3/§5 引用的 `prepare/gi.rs`、`render/passes/gi/mod.rs` 行号是立案时读数，本段在同一批文件里加了门控代码后已整体后移（按函数名定位：`prepare_gi` 现于 `prepare/gi.rs:79`、`GiFrameDraw::record` 现于 `render/passes/gi/mod.rs:1134`）。**两者的实测与现行行号一律以 [11.8.1](11.8.1-口径与计时基线.md) 和各施工记录为准**，本文只作立案时意图的历史记录。

**一句话说明（2026-12-08 扩展）**：本段的最终任务 = **按画面变化的粒度，选择不同的光照缓存更新方式**——全静→整链冻结（11.8.1–4 已实现）、只相机移动→world-side 冻结、仅重跑屏幕链（11.8.6）、只场景变化→world-side 增量（受影响 patch 增量重估 + 自发光增量表）+ 屏幕链全量（11.8.7）、两者都变→全量（11.8.8）。核心仍是"充分吃缓存红利、不降质量、不退化为关 GI"，但更新策略从"二值全静跳过"升级为"四档按粒度"。

---

## 1. 背景与已核实事实

### 1.1 用户口径

用户在运行实例（BRP 端口 15702）上观察到"非最小化时 GPU 被占满"，让我定位原因。诊断结论（§1.2）：GPU 饱和的主因是 **SCGI 表面缓存每帧固定约 8.3 ms**。用户据此要求在步骤 11 新增一小步（11.8）做优化，方式固定为：

> **GI 静态/收敛跳过（收益最大，治本）**：相机不动且 `converged_ratio` 达标时，跳过 `scrolling`/`eviction`/`defrag`/`emissive_build`（这些只在几何变化时才有意义），甚至整条 GI 链每 N 帧跑一次。上限参考：等于把 GI 关掉的 8.5ms 省下来，GPU 占用从 ~100% 降到 ~55%。

并明确两条约束：

- **SCGI 必须保留，不降低渲染质量**——目标不是关 GI，而是在场景静态时"充分发挥 cache 优势"。
- **优先采用 Unity 7（= Unity 6000.7 / URP SCGI）源码里的优化方案**；若 Unity 没有对应做法，再用本工程自研门控。

### 1.2 性能诊断实测（2026-12-07，运行实例 BRP 15702）

用 BRP `gi_stats` / 帧计时读数的尾 180 帧均值（丢前 40 帧预热）做 A/B：

| 组 | `gpu_total` | `gpu_gi` |
|---|---|---|
| GI 开（`enabled=true`、`quality=medium`、`res=32`、`cascades=4`） | **18.27 ms** | **8.33 ms** |
| GI 关 | 9.75 ms | 0.00 ms |

- 关 GI 后 `gpu_total` 降 **8.5 ms**、GPU 占用约 **100% → ~55%**——表面缓存就是 GPU 饱和的主因。
- **分辨率实验**：`res` 32→16 时 `gpu_gi` 只 8.3→7.8 ms。⇒ 成本**不由体素数 / 射线量决定**，是每帧全量 per-patch / 全屏 pass 的**固定开销**（与 9.10 审计记录"budget 压 40 倍仅 −1.1 ms"、"自发光全量重建按容量调度"B10 一致）。
- **计时口径坑**：`gpu_lighting_ms` = `GBuffer→Lighting` 整段，**含 GI 与 SSAO**；`gpu_gi_ms` 是其子集（`GBuffer→SurfaceCache`）。二者不能相加。
- **帧节奏**：`driver/pacing.rs` present mode 是 **MAILBOX**（`pacing.rs:5-6` 明确"保持 MAILBOX"），帧率同步靠 winit `reactive(1/刷新率)` 节流（`pacing.rs:26-29`）。GPU 帧 ~17 ms ≈ 60 Hz 预算 ⇒ 占满。

### 1.3 现役 GI 录制链与既有门控（`driver/render_loop/prepare/gi.rs` + `render/passes/gi/mod.rs`）

每帧录制序列在 `GiFrameDraw::record`（`render/passes/gi/mod.rs:922-993`）固定为：
`scrolling → eviction → defrag×waves → alloc → emissive_build → light_sampling → estimation → bounce_alloc → spatial_filter → temporal_filter → screen_gather(1/4 屏) → denoise×2 → upsample(全屏)`，**没有任何"静态/收敛"总门控**。

但逐 pass 看，`prepare_gi`（`prepare/gi.rs:72` 起）里**已有两处按需门控**，必须如实列出——否则会误报"跳过 scrolling/defrag 能省一大笔"：

| 阶段 | 现役门控 | 相机静止且无脏集时是否已跳过 | 证据 |
|---|---|---|---|
| `scrolling` | `offsets_changed.then(...)`（仅相机滚动时录） | **✅ 已跳过** | `prepare/gi.rs:103-104` 计算 `offsets_changed`；组装处 `scrolling: offsets_changed.then(...)` |
| `eviction` | 无（`GiFrameDraw::record` 无条件录） | ❌ 仍每帧扫 ring | `mod.rs:935-942` |
| `defrag` | `ring_holey`（空洞 ≥12% 或 ring ≥ 半容量） | **✅ 稳态已跳过** | `prepare/gi.rs:141-163`、`mod.rs:943-952`（`waves=0` 时不进循环） |
| `alloc` | 仅 `settings.seed`（每帧 1/4 屏） | ❌ 仍每帧跑 | `prepare/gi.rs:228-245` |
| `emissive_build` | `estimation && instance_count>0` | ❌ 每帧全量重建 | `prepare/gi.rs:246-263` |
| `light_sampling` | 同上 + 有灯 | ❌ 仍每帧跑 | `prepare/gi.rs:264` |
| `estimation` | `settings.estimation` | ❌ 仍每帧跑 | `mod.rs:964-966` |
| `spatial_filter` / `temporal_filter` | 每帧 | ❌ | `mod.rs:972-978` |
| `screen_gather`（1/4 屏） | 每帧 | ❌ | `mod.rs:980-982` |
| `denoise`（2 遍） | 每帧 | ❌ | `mod.rs:984-986` |
| `upsample`（全屏） | 每帧 | ❌ | `mod.rs:988-990` |

**推论（决定 D1 的关键）**：用户点名的 `scrolling` 与 `defrag` **现役已在静态时跳过**；剩下未门控的 `eviction`/`alloc`/`emissive_build` 是 world-side 的小块，而 §1.2 的分辨率实验证明 **8.3 ms 主要由未门控的 estimation + 全屏 screen 侧（screen_gather/denoise/upsample）固定开销构成**。所以**只跳 world-side 拿不到 8.5 ms**，必须能跳"整条链"（或至少 estimation + 全屏 screen 段）才能逼近"等于关 GI"的上限。这与用户"甚至整条 GI 链每 N 帧跑一次"的提法一致（见 §6-D1）。

### 1.4 Unity 7（URP SCGI）有没有现成方案

结论（据[Unity SCGI 实现](../../../笔记/光照与材质/Unity SCGI 实现.md)、[9.10 审计报告](../../9-表面缓存全局光照/9.10-SCGI与Unity7对照审计/审计报告.md)）：

- **Unity 的链路"每帧都跑"，没有整帧/整链跳过**：它靠**时域滞后**做收敛——patch 时域在长期滞后 `0.995` 与短期滞后（`TemporalSmoothing` 映射到 0.75~0.95）间插值；`update_count < updateMax=32` 时用精确累计平均，超过后指数混合接管（`Unity SCGI 实现.md` 时域段）。`updateMax=32` 之后即使"收敛"也继续每帧采样。⇒ **"整链每 N 帧跑一次 / 收敛后跳过"是本工程自研，Unity 没有对应做法**，计划里不得冒充 Unity。
- **Unity 有的、本工程缺的"增量"优化**（这才是"优先用 Unity"的真实落点）：
  - **自发光增量表**：Unity 用 `EmissiveTriangleAddition/Removal.compute` 只处理变更三角；本工程 `emissive_build.wgsl` **每帧全量重建约 63071 个自发光三角**（`prepare/gi.rs:246` 注释"估计开且光线求交开着就每帧重建"）。审计 **B10** 明确记此差异（`审计报告.md` §4.2 R4/B10）。
  - **`ObjectDispatcher` 变更集**：本工程已用 ECS `Changed<>` + 资产事件重挂脏标等价（审计 §2.2 判"等价"）——**无需引入**。
  - **AS 增量 Add/Update/Remove**：本工程 TLAS 每帧 full BUILD、BLAS 按 mesh 缓存，审计判"等价，量级见 9.5/9.8"。
- **可复用的 Unity 语义**：把 Unity 的"收敛"判据（`update_count ≥ updateMax=32`，即 `gi_stats` 里的 `converged_ratio` 口径，`remote/features/gi.rs:443-457`）借来当门控信号，是"优先采用 Unity 思路"的合理落点。

### 1.5 门控信号从哪来（现役缺口，施工时钉明）

门控需要三个 CPU 侧信号，**现役都没有现成的**：

- **相机静止**：可从 `GiFrameLocal` 已有的 `prev_view_proj`（`prepare/gi.rs:204`）或 `prev_offsets` 比对得到——**现成**。
- **场景无脏集**：没有"本帧是否有实例/网格/材质/自发光/灯光变更"的 CPU 汇总标志；上传链在 `driver/upload.rs` 里扫脏行，需把"本帧脏集是否为空"汇成一个布尔暴露给 `prepare_gi`（`§6-D2`）。
- **收敛达标**：`converged_ratio` **只在 BRP `gi_stats` 里抽样 64 条 patch 统计**（`remote/features/gi.rs:423-471`），`prepare_gi` 侧没有持久化收敛状态。需要施工时选：① 用"相机静止 + 无脏集持续 ≥ K 帧"的近似（K 与 `updateMax=32`/`samples` 挂钩）；② 定期 readback `counters` 或抽样判断后缓存到 `GiFrameLocal`。见 `§6-D2`。

### 1.6 为什么独立成段，以及与步骤 11 步骤级边界的例外

- 步骤 11 其它段（11.1–11.7）的步骤级第一判定线是"**零行为变化**"，因为它们都是结构回填、不进二进制或语义等价。**11.8 是步骤 11 唯一的运行期性能段**，判定线不是"零行为变化"，而是"**静态/收敛帧视觉等价 + 动态帧不降质量 + 省回目标耗时**"（见 §4）。这是一处**显式例外**，必须在步骤 README 与路线图的 11.8 边界里写清，避免与"不改渲染结果"字面冲突（见 §2 边界）。
- 依赖顺序：11.8 直接改 `prepare/gi.rs` 编排与 `render/passes/gi/mod.rs` 的 `GiFrameDraw` 组装，**与 11.4（`resident`/`layout` 搬家）、11.5（`Light` 合并）、11.6（改名）、11.7（分配绑定公共件）文件不重叠**，可独立开工；但 `prepare_gi` 若因 11.5 改过 `LightClusterTable` 引用，开工时按函数名重新定位（不以行号）。
- 与已登记但未做的 **9.11「SCGI 估计链结构性对齐」**（P1 10 项含 B10）有交集：**B10 自发光增量现已按 2026-12-08 口径拉入本段**（`§6-D4` 修订）；B1–B9 的采样/可见性/心跳数值对齐仍归 9.11，不在本段。

### 1.7 按画面变化粒度分档的缓存更新（2026-12-08 用户扩展口径）

用户 2026-12-08 追加口径：**本小结的任务不止"全静则整链跳过"，而是"按画面变化的粒度，选择不同的光照缓存更新方式"**。从"相机变"与"场景变"两类脏源出发，缓存更新分四档：

| 变化粒度 | 判据 | world-side（世界空间 patch/probe 辐照度） | screen-side（屏幕 gather/滤波/上采样） | 复用策略 |
|---|---|---|---|---|
| **全静** | 相机静 + 场景净 + 光/环静 + 收敛 | 不变 → **整段冻结** | 不变 → **整段冻结** | 上一全量帧（11.8.1–4 已实现） |
| **只相机移动** | 仅 `view_proj` 变，场景净 | 与相机无关 → **可冻结** | 施主/重投影全变 → **必须重跑** | 复用 world-side 缓存，只跑屏幕链（11.8.6） |
| **只场景变化** | 仅 `scene_clean=false` | 受影响 patch/probe 与自发光表 → **增量更新** | 必须重跑 | world-side 增量 + 屏幕链全量（11.8.7） |
| **两者都变** | 相机变 + 场景变 | 必须更新 | 必须更新 | 无可复用 → 全量（11.8.8） |

**分档的 pass 归属（施工 11.8.6 须逐项复核，本节只给立案时的初判，不作最终事实）**：

- **world-side（初判与相机无关，只相机动档可冻结）**：`scrolling`（⚠️ 由相机中心 `offsets` 触发，须复核是否真可冻结）、`eviction`、`defrag`、`alloc`、`emissive_build`、`light_sampling`、`estimation`、`bounce_alloc`、`spatial_filter`（⚠️ 须复核是否纯世界空间邻域）。
- **screen-side（随相机变，必须重跑）**：`temporal_filter`（重投影）、`screen_gather`、`denoise`、`upsample`。
- **决定"只相机动"能否落地的耦合点**：`estimation` 的种子可选"用上一帧屏幕辐照度播种"（`prepare/gi.rs:201-202` 的 `bit1 = patch_seeding`）。相机移动后旧屏幕 seed 失效；只跑屏幕链时 estimation 本就跳过，但**恢复全量（场景变/两者都变）那一帧**若仍读一张因相机移动而过期的屏幕 seed，会污染重估。落地二选一：① 在"world-side 曾被冻结"后的首个全量帧先关 `bit1`（CPU 侧改 uniform，**不动 WGSL**，见 §6-D5 首选）；② 用保存的 `view_proj` 正确重投影 seed（最小 WGSL）。

**对既有决策的修订**：本扩展**推翻** §2 原第 4 条"不再列只跳 estimation + screen 段备选"与 §6-D1"整链跳过、部分跳过不采用"的排他结论；`estimation` 屏幕 seed 依赖切断（§6-D5）与 `emissive_build` 增量表（原 §6-D4 归 9.11 的 B10）**均拉入本段**。

---

## 2. 范围与边界

**范围（做）**

1. 在 `prepare_gi` 里引入一个**静态/收敛门控状态机**（新状态挂在 `GiFrameLocal`），依据"相机静止 + 无脏集 + 收敛达标"三信号决定本帧 GI 是"全量跑 / 跳过 / 每 N 帧刷新"。
2. **跳过实现**：被跳过时 `prepare_gi` 不录制 GI 链（等价返回 `None` 那样不产生 `GiFrameDraw` 的绘制），但**必须保持历史连续性语义**——不得像"GI 关"分支那样把 `was_enabled` 置 false 打断 `history_contiguous`，也不得推进 `frame_index`/`prev_view_proj`/`prev_offsets`（否则恢复时重投影错帧）。合成端读的 `scgi_irradiance` 目标图像是持久的，跳过期间保留上一收敛帧内容，正合静态语义。
3. **可配刷新间隔 N**：即使静态收敛，也允许每 N 帧强制全量跑一次（默认推荐见 `§6-D3`），用来兜住"缓变的动画/灯光/漏更新"导致的轻微陈旧；N=0 语义为"收敛后完全不再跑"。
4. **按变化粒度分档更新（§1.7，§6-D1 修订）**：全静→整链冻结（11.8.1–4 已实现）；**只相机移动→world-side 冻结、仅重跑屏幕链**（11.8.6）；**只场景变化→world-side 增量（受影响 patch 增量重估 + 自发光增量表）+ 屏幕链全量**（11.8.7）；**两者都变→全量**（11.8.8）。原"只跳 estimation + screen 段不采用"的结论作废。
5. BRP 只读读数：在 `gi_stats`（或新只读方法）暴露**门控状态**（`frozen` / 距上次全量跑的帧数 / 累计跳过帧数），便于对账"跳过是否生效、省了多少帧"，不改既有字段语义。
6. 记录 11.8.1 的 per-pass 计时拆解、门控信号来源、跳过前后 A/B 读数与视觉对照（静态收敛帧 diff）。

**边界（不做）**

- **不降渲染质量**：不靠降采样/降档/关 pass 冒充优化；静态收敛帧必须与不优化时**视觉等价**（逐像素 diff 落噪声内或 ≤ 阈值），动态时**仍全量跑**、质量不降。
- **默认不改 pass 算法**，只动**调度层（录不录这一段 / 走哪一档更新）**；**两处经批准的例外**：① 只相机移动档须**切断 `estimation` 对上一帧屏幕辐照度 seed 的依赖**（§6-D5：优先 CPU 侧关 `bit1`，必要时最小 WGSL 重投影）；② 只场景变档须引入**自发光增量表**（Unity `EmissiveTriangleAddition/Removal` 的等价物，原 B10 拉入）与**受影响 patch 的增量重估**（§6-D6）。这两处之外，不改 estimation/滤波/几何/布局语义。
- **不接管 9.11 的估计链数值对齐**（B1–B9 的采样/可见性/心跳改动）；**B10 自发光增量化为本段例外，已拉入（§6-D4 修订）**。**不接管自发光容量扩容。**
- **不引入通用帧调度框架 / 新依赖**；门控状态就用 `GiFrameLocal` 挂字段。
- **不改 BRP 既有方法名与字段语义**（可增只读字段/新方法）；不改 `TimestampPoint` 家族（沿用现有计时或临时加）。
- **不退化为"关 GI"**：跳过仅在"静态 + 无脏集 + 收敛"三条件同时成立时发生；任一条件破立即恢复全量。

---

## 3. 任务拆解

### 11.8.1 口径复核、per-pass 计时与基线（开工时建 `11.8.1-口径与计时基线.md`）

1. 按**函数名**重新定位 `prepare_gi`、`GiFrameDraw::record` 及 §1.3 的现役门控，确认"scrolling/defrag 已门控"结论仍成立。
2. 用现有计时（`TimestampPoint` / BRP `monitor-stats`）或临时插桩，产出**逐 pass 耗时拆解**（scrolling / eviction / defrag / alloc / emissive_build / light_sampling / estimation / filters / screen_gather / denoise / upsample），定出"跳哪几段能省多少 ms"。
3. 记基线：`gpu_total`/`gpu_gi` 尾 180 帧均值、`converged_ratio`、`cargo test -p ash_renderer --lib` 通过数、clippy 告警数。
4. 复核 §6 已按推荐拍板的 D1～D4：只做实测校准（尤其 D1 的 per-pass 计时、D2 的 K 值、D4 的自发光开销），不改默认选择。
5. 产出：`11.8.1-口径与计时基线.md`。

### 11.8.2 门控信号与状态机（开工时建 `11.8.2-门控状态与信号.md`）

1. 在 `GiFrameLocal` 增静态/收敛状态字段（`static_frames`、`frozen`、`frames_since_full`、`last_full_frame` 等），不新开资源。
2. 接三信号：相机静止（`prev_view_proj`/`prev_offsets` 比对）、无脏集（把上传链脏集汇成布尔，`§6-D2`）、收敛（近似 K 帧或 `counters` 抽样，`§6-D2`）。
3. 实现"进入冻结/退出冻结"的状态迁移：任一条件破立即退出并全量跑；退出后保证 `frame_index`/`prev_view_proj`/历史连续性不被打断。
4. `cargo check`/`clippy` 通过。
5. 产出：`11.8.2-门控状态与信号.md`。

### 11.8.3 跳过落地 + 每 N 帧刷新（开工时建 `11.8.3-跳过与周期刷新.md`）

1. 在 `prepare_gi` 按门控状态决定"返回不录制 / 每 N 帧全量"。跳过路径复用现有"不产生 `GiFrameDraw`"的形态，但**不复用 GI 关分支的 `was_enabled=false` 语义**（新分支）。
2. D1 当时已定整链跳过（注：该"不实现部分跳过"的历史结论已被 2026-12-08 扩展推翻，部分跳过即"只相机动"档，改在 11.8.6–11.8.8 实现；本节仅作已收官记录）。
3. 全量刷新帧（每 N 帧）照常跑完整链，验证恢复无鬼影/闪烁。
4. `cargo check`/`clippy` 通过。
5. 产出：`11.8.3-跳过与周期刷新.md`。

### 11.8.4 视觉对照、BRP 读数与判定线核销（开工时建 `11.8.4-判定线核销.md`）

1. 静态收敛帧 A/B diff（优化开/关），量化视觉等价；动态/相机移动序列对照质量不降。
2. 加 `gi_stats` 门控只读字段，记录跳过帧数与省回耗时。
3. 按 §4 逐条核销，三处状态同步（路线图总览/当前位置/步骤 README）。
4. 产出：`11.8.4-判定线核销.md`。

### 11.8.5 冻结期间 GI 设置变更并入门控（开工时建 `11.8.5-设置变更并入门控.md`）

**来源**：2026-12-08 收官后风险复核的实测发现，缺口与复现证据见 [11.8.4 补记](11.8.4-判定线核销.md#补记2026-12-08收官后复核发现的门控缺口)。

**问题**：现役门控五路信号（相机 / 场景 / 灯光 / 环境 / IBL 重烘）**均不覆盖 `GiSettings` 自身**。冻结期间改任何 GI 参数（画质档 `samples`/`denoise_passes`、`emissive_intensity`、`lookup_samples` 等），链路继续跳过，画面停留在**旧参数烘焙的辐照度**上，直到相机移动或场景变化才生效。玩家「站定开设置调画质」是常见操作，表现为滑杆拖了没反应。

1. 新增**第六路信号 `settings_static`**：对影响 world-side / screen-side 输出的 `GiSettings` 字段取**指纹**，与 `GiEnvKey` 同款按位比较（`f32::to_bits()`，**不做容差**）——改一点点也算变更，宁可多跑一帧全量。
2. 指纹须**覆盖面板直改路径**：工具面板直接持有 `&mut GiSettings`（`overlay/tool_window/gi.rs:208` 的 `show_scgi_card`），**不经** `gi_set`；所以**不能**只在 BRP 写方法里加计数器，必须比对设置指纹本身。
3. 清零点接入既有状态机：`settings_static == false` 时清零 `static_frames`，处置等价于「相机移动」。
4. 指纹字段集须**逐一列明**并加单测锁定，避免后续新增设置项时漏登记（漏登记即重新引入本缺口）。
5. 只读可观测：`gi_stats.gate` 增 `settings_static` 字段，**不改**既有字段语义。
6. 判定：见 §4 判定线⑬。
7. **执行顺序先于 11.8.6**（序号已按此排定：本项为 11.8.5，脏源分档改写顺延为 11.8.6）——11.8.6 要把二值门控改写为脏源分档（`world_dirty`/`view_dirty`），本项是新增一路信号，先落可并入同一次改写，避免 11.8.6 返工。
8. `cargo check`/`clippy` 通过，产出 `11.8.5-设置变更并入门控.md`。

### 11.8.6 分级门控与"只相机动"仅屏幕链（开工时建 `11.8.6-相机移动仅屏幕链.md`）

1. 复核 §1.7 的 pass 归属，逐 pass 验证相机独立性——重点三个存疑项：`scrolling`（由 `offsets` 触发）、`spatial_filter`（是否纯世界空间邻域）、`estimation` 的屏幕 seed 依赖。复核若有 pass 实为相机相关，则移出冻结集、随屏幕链一起跑。
2. 门控从**二值**扩为**脏源分档**：登记 `world_dirty`（场景/自发光/灯光/环境 → 需 world-side 更新）与 `view_dirty`（相机 → 需屏幕链重跑），不再只输出单一 `frozen`。
3. **只相机移动档**：world-side 整段不录，只录 `temporal_filter / screen_gather / denoise / upsample`；`temporal_filter` 的重投影须随新 `view_proj` 更新（确认其用的是本帧 frame UBO 的 `prev_view_proj`，而非冻结时停留的旧值）。
4. **切断 estimation 屏幕 seed**：在 world-side 冻结后首个恢复全量的帧，先关 `bit1`（§6-D5 首选，CPU 侧改 uniform）或正确重投影，避免过期 seed 污染重估。
5. 判定：只相机动序列画面无鬼影/漏光，world-side 辐照度复用不产生可见陈旧差；BRP 可观测"本帧只跑屏幕链"。
6. `cargo check`/`clippy` 通过，产出 `11.8.6-相机移动仅屏幕链.md`。

### 11.8.7 只场景变化：world-side 增量更新（开工时建 `11.8.7-场景增量更新.md`）

1. **自发光增量表**（B10，Unity `EmissiveTriangleAddition/Removal` 等价物）：只处理本帧变更的自发光三角，替换 `emissive_build.wgsl` 每帧全量重建（约 63071 三角）。这是 §2 批准的 WGSL 例外之一。
2. **受影响 patch 增量重估**：以片段脏集驱动 `estimation` 只跑受影响 patch（优先复用既有 `active_patches` / `InstanceLedger` 脏集，§6-D6），而非全库重估。
3. 判据衔接：`scene_clean=false` 时进入本档；增量本身出错时回退全量兜底，不得静默漏更新。
4. 判定：只场景变序列与全量重估**视觉等价**（受影响区域正确、无残留旧辐照度，diff 落噪声内），耗时显著低于全量。
5. `cargo check`/`clippy` 通过，产出 `11.8.7-场景增量更新.md`。

### 11.8.8 四档组合、退档矩阵与判定线核销（开工时建 `11.8.8-分档核销.md`）

1. 四档矩阵联测：全静 / 只相机 / 只场景 / 两者都变，逐档 BRP 读数与 A/B 对照，验证档间切换（相机↔场景↔全量）历史与缓存不断裂。
2. 按 §4 新增判定线 ⑨–⑫ 逐条核销。
3. 三处状态同步（段 README / 路线图 / 步骤 README），并把本段一句话由"全静跳过"改为"按粒度分档更新"。
4. 产出：`11.8.8-分档核销.md`。


---

## 4. 判定线草案

1. **省回目标耗时**：静态收敛场景下 `gpu_total` 相对基线下降，方向对齐"A/B 上限 8.5 ms"；实测值写入记录，不预先写死百分比（以 11.8.1 计时基线为准）。
2. **静态视觉等价**：同一静态机位，优化开/关的**收敛终帧逐像素 diff 落噪声内或 ≤ 约定阈值**（阈值在 11.8.1 固定，例如 max abs diff 与 mean 双阈值），不得靠降采样。
3. **动态质量不降**：相机移动 / 场景增删序列下，门控**不触发跳过**（或触发后立即恢复），画面无闪烁、无鬼影、无漏更新；动态路径与优化前逐帧一致。
4. **历史连续性**：跳过再恢复时，`frame_index`/`prev_view_proj`/`history_contiguous` 不断裂，重投影无跳变（走查 + 读数为证）。
5. **不退化关 GI**：`git grep` 证明跳过仅在"静止+无脏集+收敛"三条件成立时发生；任一条件破全量跑。
6. **窄口验收**：`git diff` 集中在 `prepare/gi.rs`、`render/passes/gi/mod.rs`（+ 可能的上传链脏集布尔 + `remote/features/gi.rs` 只读字段）；**WGSL 仅允许 §2 批准的两处例外**（`estimation` seed、`emissive_build` 增量），其余不改 WGSL 算法 / 布局 / BRP 方法名与既有字段语义。
7. **零回归**：`cargo test -p ash_renderer --lib` 通过数不低于基线、clippy 零新增 warning；无新 VUID。
8. **门控可观测**：BRP 能读出 `frozen`/跳过帧数，用于"是否真的在跳"的对账。
9. **只相机动档**：仅屏幕链重跑、world-side 零录制（BRP 可观测本档跳过段），画面无鬼影/漏光，耗时低于全量。
10. **只场景变档**：增量更新结果与全量重估**视觉等价**（逐像素 diff 落噪声内），自发光三角随增删正确追踪、无残留。
11. **分档互不污染**：任一档切换（相机↔场景↔全量）时历史连续性、world-side 缓存不断裂、无陈旧残留。
12. **边界窄口（修订）**：除 §2 批准的两处例外（estimation 屏幕 seed 切断、自发光增量表）外，不改任何 pass 算法；其余改动集中在调度层与脏源分档。
13. **设置变更即时生效（2026-12-08 新增）**：冻结态下改任一影响输出的 `GiSettings` 字段，`static_frames` 立即清零、当帧或下一帧恢复全量；**验收须用同机位、只改设置档的对照**——「改完仍冻结」的帧须与冻结态自然噪声同量级，而「真重算」帧须**显著偏离**该噪声上界（2026-12-08 实测冻结噪声 mean 0.043~0.055 / max 13 / >2 占比 0.97~1.25%），以证明改动确实被吸收、不是靠噪声掩盖。

---

## 5. 风险与回退

- **漏更新导致鬼影/闪烁**：静态判据太松（把"慢动画/灯光呼吸"误判为静止）会冻结在陈旧帧。缓解：三条件同时成立才跳 + 每 N 帧强制刷新 + 退出条件含"任何脏集/相机变化"；AR 与逐帧序列验收（判定线③）。
- **收敛信号不可得**：`converged_ratio` 只有 BRP 抽样。缓解：先用"静止+无脏持续 K 帧"近似（K 对齐 `updateMax=32`/`samples`），或周期性抽样缓存；`§6-D2` 拍板。
- **历史连续性被打断**：复用"GI 关"分支会置 `was_enabled=false`。缓解：新开"冻结"分支，保持 `was_enabled=true` 且不推进帧号/矩阵（判定线④）。
- **部分跳过收益需分档验证**：§1.2 分辨率实验证明 world-side 不是 8.3 ms 主因，但"只相机动"档的价值在"省掉 estimation + 全屏 screen 的大头"；11.8.6 须实测该档相对全量的省回量作证据（§6-D1 已从整链跳过修订为分档）。
- **只相机动档 world-side 缓存陈旧**：若世界空间结果其实隐含相机依赖（如 `scrolling` 由 offsets 触发、`spatial_filter` 邻域），冻结 world-side 会漏更新。缓解：11.8.6 逐 pass 复核相机独立性；存疑段移出冻结集、随屏幕链跑。
- **场景增量漏更新**：脏 patch/脏三角登记不全 → 残留旧辐照度。缓解：11.8.7 以增量结果对全量做 diff 回归（判定线⑩），增量出错时回退全量兜底。
- **冻结期间改 GI 设置被吞（2026-12-08 复核实测，未规避）**：五路信号不含 `GiSettings`，冻结态改画质档 / `emissive_intensity` 等参数后链路继续跳过，画面停在旧参数结果上；工具面板滑杆（`overlay/tool_window/gi.rs:259`/`281`/`315`）表现为拖了没反应。缓解：11.8.5 新增设置指纹信号 + §4 判定线⑬。**注意**：面板直改 `&mut GiSettings` 不经 `gi_set`，故「在 `gi_set` 里加写计数器」覆盖不了面板路径，须比对指纹本身。
- **行号漂移**：11.4/11.5 可能改动 `prepare_gi` 引用；一律按函数名定位，文档行号只作立案快照。
- **回退**：本段独立成段，`git revert` 不影响 11.4–11.7 与 9.11。

---

## 6. 待决项（2026-12-07 拍板，2026-12-08 修订 D1/D4 并新增 D5/D6）

> 2026-12-07 用户「先按推荐定计划」拍板：D1～D4 按下列推荐执行；11.8.1 只做实测复核（尤其是 D1 的 per-pass 计时、D2 的 K 值校准），结论不翻默认选择，除非实测证据直接反驳。
> **2026-12-08 用户扩段口径**：D1 由"整链跳过"改为"分档更新"，D4 自发光增量由"可选归 9.11"改为"必做拉入"，并新增 D5（estimation 屏幕 seed 依赖）、D6（增量脏 patch 来源）。

- **D1 跳过粒度（2026-12-08 修订：分档更新）**：从"整链跳过"扩为**按变化粒度分档**（§1.7）——全静整链冻结 / 只相机动仅屏幕链 / 只场景变 world-side 增量 / 两者都变全量。原"部分跳过不采用"的排他结论**作废**；"只跳 estimation + 全屏 screen 段"正是"只相机动"档，现正式纳入（11.8.6）。
- **D2 门控信号来源（已定：三信号，零额外 readback）**：① 相机静止用 `prev_view_proj`/`prev_offsets` 比对（现成）；② 无脏集——把上传链脏集汇成一个只读布尔暴露给 `prepare_gi`（若上传链已有可复用汇总点则复用，否则新增一个只读标志）；③ 收敛用「相机静止 + 无脏集持续 ≥ K 帧」近似，K 与 `UPDATE_MAX=32`/`samples` 挂钩（不用周期 readback `counters` 的抽样方案）；11.8.1 实测校准 K 的取值。
- **D3 刷新间隔 N（已定：默认 N=0，保留可配）**：静态收敛后**默认完全跳过（N=0）**，但保留可配 N 用于兜底（如发理缓变动画/漏更新时设 N=60 ≈ 1 s 强制刷新）；N 作为 `GiFrameLocal` 侧内部常量 + BRP 只读可观测（不新开 `GiSettings` 项，除非实测证明需要线上调）。
- **D4 自发光增量（B10）入段（2026-12-08 修订：拉入本段）**：Unity 的 `EmissiveTriangleAddition/Removal` 增量由"可选"改为**必做**，落在 11.8.7；**B10 从 9.11 拉入本段**。§1.2 分辨率实验说明它不主导 8.3 ms 上限，但"只场景变档"的正确增量语义需要它 ⇒ 不再是纯性能项，而是分档正确性项。
- **D5 estimation 屏幕 seed 依赖（2026-12-08 新增）**：只相机动档须处理 `bit1 patch_seeding` 的过期 seed。**首选 CPU 侧在 world-side 冻结后首个全量帧关 `bit1`**（改 uniform，不动 WGSL）；若 11.8.6 实测关 seed 造成可见收敛变慢，再评估"用保存 `view_proj` 正确重投影 seed"的最小 WGSL 方案。默认走 CPU 侧。
- **D7 设置变更信号接入方式（2026-12-08 新增，按推荐执行）**：取**设置指纹按位比对**（与 `GiEnvKey` 同款），接为门控**第六路信号**、`settings_static == false` 时清零 `static_frames`；**不采用**「在 `gi_set` 里加写计数器」——工具面板直接改 `&mut GiSettings`、不经 BRP 写方法，计数器覆盖不了面板路径。指纹字段集须逐一列明 + 单测锁定，防后续新增设置项漏登记。落点在 11.8.5，执行顺序先于 11.8.6（序号已按此排定）。
- **D6 增量重估的脏 patch 来源（2026-12-08 新增）**：`estimation` 只跑受影响 patch 需一个"脏 patch/脏三角"集合。优先复用既有 `active_patches` 与 `InstanceLedger` 脏集，不新开全局扫描；若复用不足，11.8.7 补一个最小脏集登记。
