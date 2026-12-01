# 施工计划：10.8 SCGI 收敛与质量档位（借鉴 Unity 17.7）

> **所属步骤**：[步骤 10：表现与使用体验优化](../README.md) · 第八段（10.8）
> **前置条件**：步骤 9（9.5–9.10 表面缓存 GI 全链路与 Unity 7 对照审计）、[10.7 SCGI 表面缓存能量与法线修复](../10.7-SCGI表面缓存能量与法线修复/施工计划：SCGI表面缓存能量与法线修复.md)、[10.5 Egui 重构与全局渲染管线面板](../10.5-Egui重构与全局渲染管线面板/README.md)
> **本段目标**：把 Unity 17.7 URP SurfaceCache 里"让缓存**快**收敛、让成本**可调**"的那几套机制搬到本仓库——新 patch 用上一帧屏幕辐照度做种子并置半收敛状态、采样/滤波/解析参数打包成四档画质、多跳"读取"与 bounce"申请"拆成两个开关、1/4 屏幕解析改成锥内抖动采样。
> **状态**：🟡 已施工（2026-12-01，分支 `goal/10.8`）——四件事全部落地，判定线 4 过 / 1 部分 / 3 未达；2026-12-01 复审修掉 `bounce_alloc` 漏打包并按「阳光照到中庭」重测，bounce 申请真正生效（patch ×6.8、多跳命中率 98%），逐条实测与偏离见[段 README](README.md)。

**一句话说明**：本段照着 Unity 17.7 的 SurfaceCache 收敛与档位机制，补上"新 patch 用上一帧屏幕辐照度做种子并直接进入半收敛"、把采样/滤波/屏幕解析参数打包成 Low–Ultra 四档、把"读多跳"与"申请 bounce patch"拆开，并给 1/4 屏幕解析加锥内抖动；它不对 SCGI 做亮度补偿、不改合成端替换公式（10.7 的范围），也不承诺把 SCGI 调到与仅天空探针 IBL 一样亮——两者量的不是同一个物理量。

---

## 0. 立案期核实（2026-12-01，Unity 17.7.0 与 `F:\okzkx\bevy` 现役 checkout）

### 0.1 Unity 17.7.0 侧的机制（逐条已核出处）

| # | 机制 | 出处 | 结论 |
| --- | --- | --- | --- |
| U1 | SCGI 直接替换 ambient，不做能量补偿 | `.../universal@0f6472166576/ShaderLibrary/GlobalIllumination.hlsl:219-227`（`SAMPLE_GI` 宏）、`ShaderLibrary/LitForwardPass.hlsl:137`、`ShaderLibrary/LitGBufferPass.hlsl:118` | `bakedGI` 整份来自 `_ScreenSpaceIrradiance`，不与 ambient 相加；室内偏暗是预期结果，Unity 没有任何"补亮"系数 |
| U2 | 新 patch 用上一帧低分辨率屏幕辐照度播种 | `.../SurfaceCacheGIRendererFeature/PatchAllocation.compute:162-208` | 运动矢量重投影 → 读 `_PreviousLowResScreenNdcDepths` → 反投影 → 平面距离 `< voxelSize` 才接受；接受后 `patchUpdateCount = PatchUtil::updateMax / 2`（`updateMax = 32`，见 `.../SurfaceCache/PatchUtil.hlsl:45`），种子同时写 `_PatchIrradiances0/1` 与统计均值 |
| U3 | 播种对 Game 相机默认开 | `.../SurfaceCacheGIRendererFeature/SurfaceCacheGIRendererFeature.cs:124-127` | `UseMotionVectorPatchSeeding(camType) => camType == CameraType.Game` |
| U4 | 首帧不混合 | `.../Runtime/Lighting/SurfaceCache/Estimation.hlsl:55-80` | `updateCount == 0` 时短时权重为 0，直接采用本帧样本 |
| U5 | 采样与滤波按四档打包（默认 Medium） | `.../Runtime/Overrides/SurfaceCacheGIVolumeOverride.cs:12`、`:206-229` | Low/Medium/High/Ultra = 样本 1/2/4/8、屏幕 lookup 2/4/8/16、denoise 1/2/3/4、时域平滑 0.9/0.8/0.7/0.6、体素分辨率 16/32/48/64；手改单项即转 Custom |
| U6 | 多跳"读"与 bounce"申请"是两个开关 | `SurfaceCacheGIVolumeOverride.cs:206-229` + `Runtime/Lighting/SurfaceCache/PathTracing.hlsl:403-441` | Medium 起 `multiBounce = true` 而 `bouncePatchAllocation = false`：二次弹射靠命中点读**已有**屏幕 patch，只有 High/Ultra 才申请新 patch（每帧上限 1024，`PatchAllocationRequest.hlsl:10`） |
| U7 | 体积外回退全局探针 | `.../SurfaceCacheGIRendererFeature/ScreenResolveLookup.compute:41-74` | 查不到 patch 且在体积外 → 取 `_GlobalProbe` 方向桶 |
| U8 | 1/4 屏幕解析是锥内抖动采样 | `ScreenResolveLookup.compute:100-160` | 1/4 像素中心起，沿 `OrthoBasisFromVector(worldNormal)` 的 `cosSpread = 0.9` 锥内取 2/4/8/16 个 lookup，按权重归一 |

### 0.2 本仓库现状（逐条已核出处）

| # | 现状 | 出处 | 与本段的差距 |
| --- | --- | --- | --- |
| L1 | 新 patch 的种子只来自天空 IBL，`update_count = 0`、`mean = 种子 l0`；代码注释自陈"9.5 还没有低分辨率辐照度生产者，先验 = 环境光" | `ash_renderer/shaders/scene/gi/patch_alloc.wgsl:53-80`、`:185-200` | 没有"上一帧屏幕辐照度"种子。相机转进新区域、物体从遮挡中露出时，新 patch 从天空亮度（室内即过亮）或历史清零状态起步重新收敛 |
| L2 | `prev_view_proj` 已进 UBO，但注释写明"本段只写不用" | `ash_renderer/src/render/resident/tables/surface_cache.rs:167-168`、`ash_renderer/shaders/common/gi_cell.wgsl:57-59` | 相机级重投影所需的矩阵已在，缺的是历史纹理与使用侧代码 |
| L3 | 首帧权重已与 Unity 等价（`old / (old + new)` 在 `old = 0` 时为 0） | `ash_renderer/shaders/scene/gi/estimation.wgsl:304-320` | 已对齐，本段不动（见 §1 的"不做"清单） |
| L4 | 样本档 1/2/4/8、预热倍率、每帧射线预算、帧稀释都已存在，但没有"画质档"概念；默认 `samples = 2`、`warmup = 4`、`budget = 262_144`、`lookup_samples = 3`、`denoise_passes = 2` | `ash_renderer/src/render/passes/gi/mod.rs:54`、`:113-140`、`ash_renderer/src/render/passes/gi/estimation.rs:218-244` | 缺档位 profile：调一档画质要手改六七个独立字段，且没有"改完回读是 Custom"的语义 |
| L5 | 多跳读取与 bounce 申请共用 `multi_bounce` 一个开关，打开即每帧最多申请 4096 条 bounce patch | `ash_renderer/shaders/scene/gi/estimation.wgsl:382`（`can_allocate = gi.frame.z != 0u && rank == 0u`）、`ash_renderer/shaders/common/gi_bounce.wgsl:17` | 比 Unity Medium 激进一档：读多跳必然连带申请，池 churn 与淘汰压力都更高 |
| L6 | 1/4 屏幕解析固定 3 个样本（播种点 + 对角 + 块心），无锥内抖动 | `ash_renderer/shaders/common/gi_lookup.wgsl:91-100`、`ash_renderer/shaders/scene/gi/screen_gather.wgsl:164`、`:207-232` | Unity 是锥内抖动 2/4/8/16 次；块内平滑度与"块状"观感差异正在这里 |
| L7 | 覆盖面靠 `reference.usable` 决定，体积外/无 patch 时覆盖率为 0，合成端回退 `ibl.diffuse * ao` | `ash_renderer/shaders/scene/gi/screen_gather.wgsl:168-200`、`ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl:226-235` | 与 U7 等价（回退目标不同：Unity 用 GlobalProbe，我们用天空 SH/16 桶），本段只补边界口径与距离淡出，不引入新回退源 |

### 0.3 立案期实测基线（沿用 10.7 收官读数与 2026-12-01 默认场景首跑）

- `scgi_stats`：`coverage ≈ 0.997`、`l0_covered_mean ≈ [409, 345, 266]`；仅天空探针 IBL 的水平方向 `probe16` 桶 4800–5200。两者不是同一物理量（前者含室内遮挡），本段不再以 IBL 亮度当 SCGI 的判定参照（口径订正见 §4 第 8 条）。
- `gi_stats.estimation`：`patches ≈ 20 794`、`bounce_hits / (bounce_hits + bounce_misses) ≈ 0.99`（10.7 修完后的读数）。
- 默认场景（21 段全开）：帧墙钟 p50 16.84 ms / p95 18.05 ms；SCGI 段首跑 8.747 ms（含首帧着色器编译，稳态读数以段 README 的 p50 为准）。
- 回归基线：`cargo test -p ash_renderer --lib` 173 通过、`cargo clippy -p ash_renderer --all-targets` 零 warning、`tools/gi_gather_test.py` 12/12。

---

## 1. 本段要做的四件事

### R1 上一帧屏幕辐照度播种与半收敛初始化（对齐 U2/U3）

新 patch 出生时不再一律从天空 IBL 起步，而是先尝试沿用"它这块表面上一帧的屏幕辐照度"，并把 `update_count` 直接置成 `UPDATE_MAX / 2`（= 16），意思是"这条 patch 已经收敛了一半"。

- **历史目标**：`ash_renderer/src/render/passes/gi/screen_gather.rs` 的 `ScgiTargets`（`:269-301`）追加一对 1/4 尺寸的历史目标（L0 = `R16G16B16A16_SFloat`、L1 = `R8G8B8A8_UNorm` 比值编码，与现役 `l0/l1` 同格式），每帧在 `denoise`/`upsample` 之后整份拷贝；尺寸变化随之重建（沿用 `ensure` 的懒建口径）。
- **重投影**：`patch_alloc.wgsl` 新 cell 分支用已进 UBO 的 `prev_view_proj` 把世界位置投到上一帧 NDC → 上一帧 1/4 像素 → 读历史 L0/L1；解码复用 `ash_renderer/shaders/common/gi_compression.wgsl` 的比值反解（现役使用点 `upsample.wgsl:106` 的 `scgi_evaluate`）。
- **有效性校验（照 U2 的两级）**：最小版只做"历史该像素有定义 + 覆盖率 > 0 + 与当前法线同半球"；加强版（判定线不达标才做）加"1/4 深度历史 + 上一帧反投影矩阵"做平面距离 `< voxelSize` 校验，与 Unity 逐条对齐。
- **接受后的写法**：`patch_irradiance0/1`、`filtered_irradiance1`、`patch_statistics.mean` 都写种子，`variance = 0`、`update_count = UPDATE_MAX / 2`；拒绝则回退现役 `seed_irradiance(n)`。
- **计量**：`counters` 数组（16 槽，现用 0/1/8/11/15）空位取 12 = `seed_accept`、13 = `seed_reject`，进 `gi_stats` 供判定线取证。
- **动态物体**：本仓库没有运动矢量 MRT 通道，重投影只做相机级；物体自身运动造成的错种子由"平面/法线一致性 + 半收敛计数"兜底，代价是首帧错种子约 16 帧内被稀释——这条写进段 README 的已知局限。

### R2 四档画质 profile（对齐 U5）

给 `GiSettings` 加 `quality: GiQuality`（`Low / Medium / High / Ultra / Custom`），四档只写既有字段，不新增采样路径：

| 档位 | samples | warmup | 每帧射线预算 | short_hysteresis | lookup_samples | denoise_passes | spatial_radius | defrag_waves |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Low | 1 | 2 | 131 072 | 0.90 | 2 | 1 | 2.0 | 2 |
| Medium（= 10.7 收官默认） | 2 | 4 | 262 144 | 0.85 | 3 | 2 | 3.0 | 2 |
| High | 4 | 4 | 524 288 | 0.75 | 8 | 3 | 3.0 | 4 |
| Ultra | 8 | 8 | 1 048 576 | 0.65 | 16 | 4 | 3.0 | 8 |

- 档位只作"批量写字段"的入口：任一字段被单独改动后 `quality` 自转 `Custom`（Unity 同款语义），不反向推导。
- BRP `gi_set` 增量字段 `quality`（枚举名），回读进 `gi_stats`；egui 的 GI 页加下拉，与既有开关同一条链。
- 预算与样本的耦合沿用 `plan_estimation_budget`（`estimation.rs:218-244`，分档 8/4/2/1 + 帧稀释）：表中的预算值只是初值，**先写后测**，以段内实测的 `scgi_ms` 与 `gpu` 总时间回填。

### R3 多跳读取与 bounce 申请分离（对齐 U6）

- UBO 里 `ring.w` 是保留位（`ash_renderer/shaders/common/gi_cell.wgsl:74`"x = 本帧整理的波数；y = 法线来源；z = 播种开关；w = 保留"），取它当 `bounce_alloc` 开关，`GiUniforms` 仍是 304B，不动布局契约。
- `estimation.wgsl:382` 改成 `can_allocate = gi.frame.z != 0u && gi.ring.w != 0u && rank == 0u`：`frame.z` 继续是"读多跳"，`ring.w` 才是"申请 bounce patch"。
- Rust 侧 `GiSettings` 加 `bounce_alloc: bool`，默认 `false`（Medium 档语义，配合 §0.1 U6）；`gi_set` 增量、egui 勾选框、`gi_stats` 回读三处同步。
- 每帧请求上限仍走 `GI_BOUNCE_REQUEST_CAPACITY = 4096`（`gi_bounce.wgsl:17`），本段不改上限，只把"是否申请"变成显式决策。

### R4 1/4 屏幕解析锥采样与边界口径（对齐 U8/U7）

- `GATHER_SAMPLE_COUNT`（`gi_lookup.wgsl:91`）从 3 提到 16，`gather_sample_offsets` 改成"按 `cosSpread = 0.9` 的锥内低差异抖动 + 固定参考样本"的生成式，`push.samples` 上限跟着放开；样本数由 R2 的 `lookup_samples` 决定，默认档保持 3 不变（默认画质读数不漂）。
- 保留现役三条稳定做法：参考几何不随抖动走、`SEED_SAMPLE_WEIGHT = 0.01` 的弱引导首样本、覆盖率只看确定性参考（`screen_gather.wgsl:168-200` 的注释理由）。
- 边界口径显式化：体积外/无 patch → 覆盖率 0 → 合成端回退 `ibl.diffuse * ao`（与 U7 等价，不引入新回退源）；若判定线要求"边界不闪"，在合成端对 `irr.a` 做距离淡出，而不是改解析端。

### 1.5 与 10.7 未达判定线的关系

10.7 的判定线 1（多跳增益 ≥ +25%）与判定线 3（暗部 p50 ≥ +50%）以"仅天空探针 IBL"为参照，而 IBL 是不含室内遮挡的露天积分——这两个阈值量的不是 SCGI 的正确性，本段**不承接这两条**，改由 §4 第 8 条给出"参照物口径订正 + 收敛速度/稳定性"这一组可证伪的替代判定线。10.7 已修的几何面法线、心跳、空间滤波放行、`micro_ao` 一律视为本段前置，不回退。

---

## 2. 边界（不在本段主张）

- 不做亮度补偿、不加 `intensity` 类艺术调档来"对上 IBL"；不改 `gbuffer_composite.wgsl` 的替换公式与 `micro_ao`（10.7 已定）。
- 不引入运动矢量 MRT 通道、不做逐物体重投影（归将来需要时的独立段）；本段重投影只做相机级。
- 不patch 池容量、级联数与体素分辨率（`SurfaceCacheConfig`，属 9.5/9.9 范围），四档不改 `volumeResolution`（Unity 有此档，我们改它会重建全表、与 9.9 标定冲突）。
- 不做 ReSTIR/路径追踪参照渲染器；收敛参照用"Ultra 档长时收敛值"自参照。
- 不改 BRP 既有方法名与参数语义，只做增量字段；不改九段录制顺序与 `TimestampPoint` 集合。
- 9.11（SCGI P1 十项：自发光投影轴/锥采样阴影射线/MIS 等）仍是独立待立项，本段不并入。

---

## 3. 任务拆解

| 子任务 | 目标文件 | 核心动作 |
| --- | --- | --- |
| **10.8.1 上一帧屏幕辐照度播种** | `ash_renderer/src/render/passes/gi/screen_gather.rs`<br>`ash_renderer/shaders/scene/gi/patch_alloc.wgsl`<br>`ash_renderer/shaders/common/gi_compression.wgsl` | ① `ScgiTargets` 加 1/4 历史对并在每帧链尾拷贝；② `patch_alloc` 新 cell 分支读历史、相机级重投影、法线/覆盖率校验，接受则写种子并置 `update_count = UPDATE_MAX / 2`；③ 计数器 12/13 与 `gi_stats` 读数；④ BRP `gi_set` 加 `patch_seeding` 开关（默认开）以便 A/B。 |
| **10.8.2 四档画质 profile** | `ash_renderer/src/render/passes/gi/mod.rs`<br>`ash_renderer/src/remote/features/render_settings.rs`<br>`ash_renderer/src/overlay/tool_window/gi.rs` | ① `GiQuality` 枚举与 `apply_preset`；② `gi_set` 的 `quality` 字段、`gi_stats` 回读、面板下拉；③ 单独改字段转 `Custom`；④ 按实测回填四档预算。 |
| **10.8.3 多跳读取与 bounce 申请分离** | `ash_renderer/shaders/scene/gi/estimation.wgsl`<br>`ash_renderer/shaders/common/gi_cell.wgsl`<br>`ash_renderer/src/driver/host/frame/gi.rs` | ① `ring.w` 承载 `bounce_alloc`；② `can_allocate` 双开关；③ `GiSettings.bounce_alloc` 默认 `false`，BRP/面板/日志三处同步。 |
| **10.8.4 屏幕解析锥采样与取证** | `ash_renderer/shaders/common/gi_lookup.wgsl`<br>`ash_renderer/shaders/scene/gi/screen_gather.wgsl` | ① `GATHER_SAMPLE_COUNT` 3 → 16 与锥内低差异抖动；② 默认档 3 样本读数不漂；③ Sponza 多机位 A/B（机位切换、静止、平移）取证，回归 `cargo test` / clippy / `gi_gather_test.py`。 |

---

## 4. 判定线草案（施工时定稿，全部实测通过才算 10.8 收官）

| # | 判定线 | 阈值 / 判据 | 验证方式 |
| --- | --- | --- | --- |
| 1 | **播种接受与半收敛状态** | 相机从走廊平移 1 m 进入未缓存区域后，新建 patch 中 `update_count == 16` 的占比 ≥ 80%，`seed_accept / (seed_accept + seed_reject) ≥ 0.5` | `gi_stats` 计数器 + `gi_set: {"view": 13}` 收敛色阶截图 |
| 2 | **收敛速度** | 新机位首帧到 `scgi_stats.l0_covered_mean` 进入"Ultra 档 300 帧收敛值 ±10%"所需帧数：Medium 档 ≤ 60 帧（施工前先测基线并写进段 README） | BRP 连续采样 + `frame_dump` 序列 |
| 3 | **无 pop-in** | 机位切换后 30 帧内，相邻帧 `ΔL > 0.05` 的像素占比 ≤ 0.5%，且不出现"整块覆盖率 0 ↔ 1 翻转"（10.7 曾在 `screen_gather` 注释里记录过 0 ↔ 600 的翻转） | 逐帧 `frame_dump` 差分统计 |
| 4 | **档位可切且默认不漂** | Low/Medium/High/Ultra 切换后 `gi_stats` 回读字段一致；Medium 与 10.7 收官读数相比，`patches` 与 `l0_covered_mean` 差异 < 2%；手改任一字段后 `quality` 回读为 `Custom` | BRP `gi_set` / `gi_stats` |
| 5 | **bounce 分离有效** | `multi_bounce = true`、`bounce_alloc = false` 时，`patches` 较基线下降 ≥ 25%，`bounce_hits` 命中率仍 ≥ 0.95，`l0_covered_mean` 变化在 ±3% 内 | BRP A/B 同进程读数 |
| 6 | **屏幕解析更平滑** | High 档 `lookup_samples = 8` 时，1/4 目标相邻块标准差较 3 样本基线下降 ≥ 30%，与 16 样本参考的均方误差 ≤ 10% | `.temp/` 导出 1/4 目标后统计 |
| 7 | **性能不退化** | Medium 档 `scgi_ms` p50 ≤ 基线 + 0.5 ms；Ultra 档给出 `scgi_ms` 与帧墙钟 p50/p95 读数（预算先写后测，超预算按帧稀释降档而不是掉帧） | `perf_stats` + `gi_stats` |
| 8 | **回归、零错误与口径订正** | `cargo test -p ash_renderer --lib` 173 通过、`cargo clippy -p ash_renderer --all-targets` 零 warning、`tools/gi_gather_test.py` 12/12、运行期零 VUID/VK-ERROR；段 README 写明"SCGI 与仅天空探针 IBL 的亮度差是物理预期"，并按本段 §1.5 替换 10.7 的两条亮度阈值 | 命令输出 + 段 README |

---

## 5. 风险与施工时钉明

- **新绑定会动布局契约**：`GI_SET_DESC`（`ash_renderer/src/render/resident/tables/surface_cache.rs:50-71`）的 b0–b15 已排满，历史纹理要么追加 b16/b17 并同步 `ash_renderer/src/render/layout_contract_tests.rs`，要么给 `patch_alloc` 另立一个采样集；施工时按"最少改动 + 契约测试全绿"择一钉明。
- **UBO 尺寸**：`GiUniforms` 现 304B 且仍有保留位（`ring.w`、`estimation_l.zw`）。若加强版校验需要 `prev_inv_view_proj`，会扩到 368B 并牵动 `GI_UBO_SIZE` 与静态断言表——最小版刻意避开它。
- **历史纹理与 resize**：`ScgiTargets` 的懒建与 `initialized` 标记要一并覆盖历史对，首帧历史未定义时必须走拒绝分支（读未初始化内容会直接变成黑 patch）。
- **默认画质不许漂**：Medium 档即当前默认，10.7 的读数与 10.6 的读数都要能在 Medium 档复现；任何"顺手改默认值"都要单独立项。
- **SCGI 冷启动读数**：首跑 8.7 ms 含着色器编译，性能判定线以稳态 p50 为准，不拿首跑数当基线。
- **`defrag_waves` 入档位**：Unity 四档是 2/4/8/16，本仓库默认 2；High/Ultra 抬它会增加每帧整理波数，需在性能判定线 7 里单列读数。

---

## 6. 材料与参考

- [Unity SCGI 实现：源码级结构与数据流](../../../笔记/光照与材质/Unity%20SCGI%20实现.md)：屏幕生成与 bounce 生成、种子重投影（§"patch 怎么分配"）、质量档位与参数面（§"参数面与质量档"）、体积外兜底。
- [9.10 SCGI 与 Unity7 URP 对照审计报告](../../9-表面缓存全局光照/9.10-SCGI与Unity7对照审计/审计报告.md)：P1 十项（9.11 范围）与本段的边界。
- [10.7 段施工计划](../10.7-SCGI表面缓存能量与法线修复/施工计划：SCGI表面缓存能量与法线修复.md)与[段 README](../10.7-SCGI表面缓存能量与法线修复/README.md)：几何面法线、心跳、空间滤波放行、`micro_ao` 与两条未达判定线的原始记录。
- [测试规范与方式](../../../../rules/测试规范与方式.md)：BRP 读数优先、打 Log 次之、鼠标注入仅无人模式。
- [登记处与记录文件夹规范](../../../../rules/登记处与记录文件夹规范.md)：本段 README、`10.8.K-` 施工记录命名与判定线核销流程。
