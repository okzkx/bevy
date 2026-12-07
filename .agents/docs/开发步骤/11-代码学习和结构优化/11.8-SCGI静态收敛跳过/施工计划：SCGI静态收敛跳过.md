# 施工计划：SCGI 静态/收敛跳过（11.8）

**状态：✅ 收官（2026-12-07，分支 `goal/11.8`）**——8 条判定线全过。任务面板见 [段 README](README.md)，施工记录见 [11.8.1](11.8.1-口径与计时基线.md) / [11.8.2](11.8.2-门控状态与信号.md) / [11.8.3](11.8.3-跳过与周期刷新.md) / [11.8.4](11.8.4-判定线核销.md)。

> **实测口径修正（2026-12-07 施工）**：本文 §1.2 的"`gpu_gi` 8.33 ms / 关 GI 省 8.5 ms / `emissive_triangles` 63071"来自立案时的 Emerald 场景快照，**在当前工作区（Sponza 默认场景）不复现**。实测 `gpu_gi` 全量 **2.288 ms**，冻结后 **0.0012 ms**，`gpu_total` 9.888 → 7.883 ms。逐项拆解：estimation ≈1.72 + 屏幕链 ≈1.53 + world-side 播种 ≈0.46 ms。**下文 §1.2 的数字仅作历史记录，验收以 [11.8.1](11.8.1-口径与计时基线.md) 为准。**

> **行号时效（2026-12-07）**：下文（§1.3、§5 等）引用的 `prepare/gi.rs` / `render/passes/gi/mod.rs` 行号是**立案时**的读数；本段施工在同一批文件里加了门控代码，这些行号已整体后移。按函数名定位即可——`prepare_gi` 现于 `prepare/gi.rs:79`、`GiFrameDraw::record` 现于 `render/passes/gi/mod.rs:1134`。施工记录里的行号是施工后的当前值。

**一句话说明**：当相机静止、场景无脏集、且表面缓存已收敛时，把整条 SCGI 链从"每帧全量跑"降为"跳过 / 每 N 帧刷新一次"，充分吃到静态场景的缓存红利，把每帧约 8.3 ms 的表面缓存固定开销省回；本段只加"静态/收敛门控 + 每帧全量→按需刷新"的调度层，不改任何 pass 的 WGSL 算法与渲染结果质量（静态收敛帧视觉等价、动态时仍全量跑），也不接管 9.11 已登记的估计链结构性对齐（B1–B10）与自发光容量扩容（D4）。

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
- 与已登记但未做的 **9.11「SCGI 估计链结构性对齐」**（P1 10 项含 B10）有交集：B10 自发光增量与"心跳"类优化归 9.11；11.8 **只在 11.8.1 实测证明 `emissive_build` 是显著开销时**，才把那部分作为可选子任务纳入（`§6-D4`），不默认接管 9.11 的数值对齐工作。

---

## 2. 范围与边界

**范围（做）**

1. 在 `prepare_gi` 里引入一个**静态/收敛门控状态机**（新状态挂在 `GiFrameLocal`），依据"相机静止 + 无脏集 + 收敛达标"三信号决定本帧 GI 是"全量跑 / 跳过 / 每 N 帧刷新"。
2. **跳过实现**：被跳过时 `prepare_gi` 不录制 GI 链（等价返回 `None` 那样不产生 `GiFrameDraw` 的绘制），但**必须保持历史连续性语义**——不得像"GI 关"分支那样把 `was_enabled` 置 false 打断 `history_contiguous`，也不得推进 `frame_index`/`prev_view_proj`/`prev_offsets`（否则恢复时重投影错帧）。合成端读的 `scgi_irradiance` 目标图像是持久的，跳过期间保留上一收敛帧内容，正合静态语义。
3. **可配刷新间隔 N**：即使静态收敛，也允许每 N 帧强制全量跑一次（默认推荐见 `§6-D3`），用来兜住"缓变的动画/灯光/漏更新"导致的轻微陈旧；N=0 语义为"收敛后完全不再跑"。
4. 按 §6-D1（已定整链跳过）实施：静态+无脏集+收敛时整链跳过，不再列“只跳 estimation + screen 段”备选。
5. BRP 只读读数：在 `gi_stats`（或新只读方法）暴露**门控状态**（`frozen` / 距上次全量跑的帧数 / 累计跳过帧数），便于对账"跳过是否生效、省了多少帧"，不改既有字段语义。
6. 记录 11.8.1 的 per-pass 计时拆解、门控信号来源、跳过前后 A/B 读数与视觉对照（静态收敛帧 diff）。

**边界（不做）**

- **不降渲染质量**：不靠降采样/降档/关 pass 冒充优化；静态收敛帧必须与不优化时**视觉等价**（逐像素 diff 落噪声内或 ≤ 阈值），动态时**仍全量跑**、质量不降。
- **不改任何 pass 的 WGSL 算法**、不改 estimation/滤波/几何/布局语义；本段只动**调度层（录不录这一段）**。
- **不接管 9.11 的估计链数值对齐**（B1–B10 的采样/可见性/心跳改动）；**不接管自发光容量扩容（D4）**。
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
2. D1 已定整链跳过：不再实现"只跳 estimation + screen 段"的部分跳过分支，跳过路径即整链不录制。
3. 全量刷新帧（每 N 帧）照常跑完整链，验证恢复无鬼影/闪烁。
4. `cargo check`/`clippy` 通过。
5. 产出：`11.8.3-跳过与周期刷新.md`。

### 11.8.4 视觉对照、BRP 读数与判定线核销（开工时建 `11.8.4-判定线核销.md`）

1. 静态收敛帧 A/B diff（优化开/关），量化视觉等价；动态/相机移动序列对照质量不降。
2. 加 `gi_stats` 门控只读字段，记录跳过帧数与省回耗时。
3. 按 §4 逐条核销，三处状态同步（路线图总览/当前位置/步骤 README）。
4. 产出：`11.8.4-判定线核销.md`。

---

## 4. 判定线草案

1. **省回目标耗时**：静态收敛场景下 `gpu_total` 相对基线下降，方向对齐"A/B 上限 8.5 ms"；实测值写入记录，不预先写死百分比（以 11.8.1 计时基线为准）。
2. **静态视觉等价**：同一静态机位，优化开/关的**收敛终帧逐像素 diff 落噪声内或 ≤ 约定阈值**（阈值在 11.8.1 固定，例如 max abs diff 与 mean 双阈值），不得靠降采样。
3. **动态质量不降**：相机移动 / 场景增删序列下，门控**不触发跳过**（或触发后立即恢复），画面无闪烁、无鬼影、无漏更新；动态路径与优化前逐帧一致。
4. **历史连续性**：跳过再恢复时，`frame_index`/`prev_view_proj`/`history_contiguous` 不断裂，重投影无跳变（走查 + 读数为证）。
5. **不退化关 GI**：`git grep` 证明跳过仅在"静止+无脏集+收敛"三条件成立时发生；任一条件破全量跑。
6. **窄口验收**：`git diff` 只涉及 `prepare/gi.rs`、`render/passes/gi/mod.rs`（+ 可能的上传链脏集布尔 + `remote/features/gi.rs` 只读字段）；不改 WGSL 算法 / 布局 / BRP 方法名与既有字段语义。
7. **零回归**：`cargo test -p ash_renderer --lib` 通过数不低于基线、clippy 零新增 warning；无新 VUID。
8. **门控可观测**：BRP 能读出 `frozen`/跳过帧数，用于"是否真的在跳"的对账。

---

## 5. 风险与回退

- **漏更新导致鬼影/闪烁**：静态判据太松（把"慢动画/灯光呼吸"误判为静止）会冻结在陈旧帧。缓解：三条件同时成立才跳 + 每 N 帧强制刷新 + 退出条件含"任何脏集/相机变化"；AR 与逐帧序列验收（判定线③）。
- **收敛信号不可得**：`converged_ratio` 只有 BRP 抽样。缓解：先用"静止+无脏持续 K 帧"近似（K 对齐 `updateMax=32`/`samples`），或周期性抽样缓存；`§6-D2` 拍板。
- **历史连续性被打断**：复用"GI 关"分支会置 `was_enabled=false`。缓解：新开"冻结"分支，保持 `was_enabled=true` 且不推进帧号/矩阵（判定线④）。
- **部分跳过拿不到收益**：§1.2 分辨率实验证明 world-side 不是主因。缓解：11.8.1 出 per-pass 计时作证据；本段已定**整链跳过**（§6-D1），计时只用于调参与记录。
- **行号漂移**：11.4/11.5 可能改动 `prepare_gi` 引用；一律按函数名定位，文档行号只作立案快照。
- **回退**：本段独立成段，`git revert` 不影响 11.4–11.7 与 9.11。

---

## 6. 待决项（已按推荐拍板，11.8.1 复核不改结论）

> 2026-12-07 用户「先按推荐定计划」拍板：D1～D4 按下列推荐执行；11.8.1 只做实测复核（尤其是 D1 的 per-pass 计时、D2 的 K 值校准），结论不翻默认选择，除非实测证据直接反驳。

- **D1 跳过粒度（已定：整链跳过）**：静态+无脏集+收敛时**整链跳过**（治本、逼近 8.5 ms 上限，符合用户「整条链每 N 帧」提法）；11.8.1 出 per-pass 计时只作**证据与调参**（若某 world-side pass 意外很贵，记录但不改变「整链跳过」大方向）。备选「只跳 estimation + 全屏 screen 段」不采用。
- **D2 门控信号来源（已定：三信号，零额外 readback）**：① 相机静止用 `prev_view_proj`/`prev_offsets` 比对（现成）；② 无脏集——把上传链脏集汇成一个只读布尔暴露给 `prepare_gi`（若上传链已有可复用汇总点则复用，否则新增一个只读标志）；③ 收敛用「相机静止 + 无脏集持续 ≥ K 帧」近似，K 与 `UPDATE_MAX=32`/`samples` 挂钩（不用周期 readback `counters` 的抽样方案）；11.8.1 实测校准 K 的取值。
- **D3 刷新间隔 N（已定：默认 N=0，保留可配）**：静态收敛后**默认完全跳过（N=0）**，但保留可配 N 用于兜底（如发理缓变动画/漏更新时设 N=60 ≈ 1 s 强制刷新）；N 作为 `GiFrameLocal` 侧内部常量 + BRP 只读可观测（不新开 `GiSettings` 项，除非实测证明需要线上调）。
- **D4 自发光增量（B10）入段（已定：默认不入，实测显著才可选纳入）**：Unity 的真实增量优化是 `EmissiveTriangleAddition/Removal`，但 §1.2 分辨率实验显示成本不由三角/体素量决定；因此**默认不纳入本段、归 9.11**，仅当 11.8.1 per-pass 计时证明 `emissive_build` 是显著开销时，作为**可选子任务**加入 11.8.3（D4 不改「整链跳过」主路径）。不默认接管 9.11。
