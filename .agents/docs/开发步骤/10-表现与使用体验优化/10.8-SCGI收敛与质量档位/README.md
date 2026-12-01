# 10.8 SCGI 收敛与质量档位（借鉴 Unity 17.7）

> **所属步骤**：[步骤 10：表现与使用体验优化](../README.md) · 第八段（10.8）
> **施工分支**：`goal/10.8`（起点 `0d979dfee`，2026-12-01）
> **状态**：🟡 已施工，判定线 8 条中 4 条通过、2 条部分、2 条不达标（逐条见 §4）

**一句话说明**：本段把 Unity 17.7 SurfaceCache 里"让缓存快收敛、让成本可调"的四套机制搬进本仓库——新 patch 用上一帧 1/4 屏幕辐照度做种子并直接进入半收敛、采样/滤波/解析参数打包成 Low–Ultra 四档、多跳"读取"与 bounce"申请"拆成两个开关、1/4 屏幕解析从固定 3 样本扩到 16 子像素锥内抖动。

---

## 1. 任务面板

| 子任务 | 施工记录 | 状态 |
| --- | --- | --- |
| 10.8.1 上一帧屏幕辐照度播种 | [10.8.1-上一帧屏幕辐照度播种](10.8.1-上一帧屏幕辐照度播种.md) | ✅ 机制就位（收敛收益受缓存生命周期限制，见 §4-① ②） |
| 10.8.2 四档画质 profile | [10.8.2-四档画质档位](10.8.2-四档画质档位.md) | ✅ |
| 10.8.3 多跳读取与 bounce 申请分离 | [10.8.3-多跳读取与bounce申请分离](10.8.3-多跳读取与bounce申请分离.md) | ✅ 开关分离；本场景 bounce 申请几乎不发生 |
| 10.8.4 屏幕解析锥采样与取证 | [10.8.4-屏幕解析锥采样与取证](10.8.4-屏幕解析锥采样与取证.md) | 🟡 采样数扩容完成，噪声判据未达（见 §4-⑥） |

---

## 2. 功能流程导读：一段数据在一帧里怎么走

**为什么先看这个导读**：本段改的是 GI 缓存"刚出生"时拿到的初值、参数怎么被打包，以及屏幕解析怎么取样本。三件事串起来就是一条数据流，分开看容易误以为它们是彼此独立的开关。

一帧里 GI 的记录顺序是固定的：`scrolling → eviction → defrag × N → alloc → emissive_build → light_sampling → estimation → bounce_alloc → spatial_filter → temporal_filter → screen_gather → denoise × N → upsample → view`（`ash_renderer/src/render/passes/gi/mod.rs` 的 `GiFrameDraw::record`）。

**播种发生在 `alloc` 这一步，读的是"上一帧的最终 1/4 屏幕辐照度"**。`alloc` 排在 `screen_gather` 之前，所以当它运行时，1/4 目标里躺着的仍是上一帧 `denoise + upsample` 之后的结果——`patch_alloc` 因此可以直接把这两张图当只读 storage image 采样，不需要额外拷一份历史。取哪一份由 `denoise_passes` 的奇偶决定：奇数遍的最终结果落在 P1（`set_reverse()` 的 b0/b1），偶数遍落在 P0，和 upsample 读的是同一张。首帧与 resize 之后目标刚重建、`ScgiTargets::initialized()` 为 false，宿主把 `history_valid = 0` 传下去，shader 一律走拒绝分支。

新 cell 出生时走 `select_seed(p, n)`：先用 `seed_irradiance(n)` 取 IBL 先验（9.5 的室外天空探针），再判断 `ring.z` 的 bit1——开了历史种子、且该世界位置重投影到上一帧 1/4 目标落在屏内、覆盖率 alpha > 0、量级有限，就用解码后的历史 L0/L1 覆盖种子，并把 `update_count` 直接写成 `UPDATE_MAX / 2 = 16`；否则仍是先验种子 + `update_count = 0`。Unity 也是这个语义（`updateMax / 2`），含义是"这条 patch 已经看过一半的样本，别让收敛动画从零重新数"。

`estimation` 随后按 `update_count` 算时域权重：种子 patch 第一帧的权重是 `16 / (16 + 2) = 0.889`，之后按 `old / (old + new)` 逐帧向 `1 - rcp(update_count)` 的稳态爬，约 30 帧后与"没播种"的 patch 完全同值——所以播种只改变出生时的初值，不改变收敛终值。

画质档位是另一条线：`GiQuality::apply` 一次性写 `samples / warmup / budget / short_hysteresis / lookup_samples / denoise_passes / spatial_radius / defrag_waves` 八个字段，`gi_set` 若同时给了显式字段，就在 apply 之后覆盖；末尾再用 `GiQuality::of()` 反查——八项全等才回读成对应档，否则是 `Custom`。面板上点五个标签是同一入口，手拖任一项滑杆就会自然转成 `Custom`。

开关分离落在 GI UBO 的 `ring.w`：`estimation.wgsl` 的 `can_allocate` 从原来的"`multi_bounce` 一个开关"变成 `multi_bounce && ring.w && rank == 0`，bounce 分配 pass 本身也要三条件齐备才录。默认 `bounce_alloc = false`——这是 Unity Medium 档的口径：允许"读"已有 bounce patch 的辐照度，但不为新命中点申请 patch。

屏幕解析在 `screen_gather` 里：`gather_sample_offsets` 的前三个偏移（播种相位 `sub`、对角 `opposite`、块心 `center`）逐位保持不变，第 4–15 个偏移按帧号在块内 16 个子像素里轮转，`lookup_samples` 只决定这一帧取前几个。默认 3 样本的读数因此与 10.7 完全一致。

---

## 3. 代码改动简要解析

`git diff --stat`（分支内未提交时的口径）：**11 文件 +443 / −43**。

- `ash_renderer/shaders/scene/gi/patch_alloc.wgsl`（+104）：`@group(4)` 新增 `scgi_l0_hist/scgi_l1_hist`（`texture_storage_2d<rgba16float/rgba8unorm, read>`）；`PushAlloc.pad0` 改为 `history_valid`；新增 `HistorySeed`/`history_seed()`/`select_seed()`；`seed_irradiance` 的 IBL 关判定改走 `ring.z` 的 bit0；新 cell 分支用 `select_seed` 并写 `update_count = 16`。
- `ash_renderer/shaders/common/gi_lookup.wgsl`（+24）：`GATHER_SAMPLE_COUNT` 3 → 16，`gather_sample_offsets` 改为 16 元素数组（前三项不动，后 13 项按帧号轮转）。
- `ash_renderer/shaders/common/gi_cell.wgsl`（+4）：`ring` 四字注释改为 `z = 播种位域 / w = bounce 申请开关`。
- `ash_renderer/shaders/scene/gi/estimation.wgsl`（+4）：`can_allocate` 加 `gi.ring.w != 0u`。
- `ash_renderer/src/render/passes/gi/allocation.rs`（+28）：`GiAllocDraw.scgi_set` 与第 5 个描述符集；`pack_alloc_push` 增加 `history_valid` 字。
- `ash_renderer/src/render/passes/gi/mod.rs`（+174）：`QualityPreset`/`GiQuality` 与四档表；`GiSettings` 三个新字段；`PATCH_ALLOC_PIPELINE` 加 `SCGI_TARGET_SET_DESC`。
- `ash_renderer/src/driver/host/frame/gi.rs`（+28）：`seed_enabled` 位域、`bounce_alloc`、`history_set` 奇偶选择、`history_valid`、bounce pass 三条件。
- `ash_renderer/src/remote/features/gi.rs`（+67）：`quality`/`patch_seeding`/`bounce_alloc` 参数与校验、`seed` 读数段、`quality` 回读。
- `ash_renderer/src/overlay/tool_window/gi.rs`（+36）：档位五个标签、`patch_seeding`/`bounce_alloc` 复选框、lookup 滑杆 1..=16。
- `ash_renderer/src/render/resident/tables/surface_cache.rs`（+11）：`COUNTER_SEED_ACCEPT = 7`、`bounce_alloc` 写 UBO 236 字节、`seed_enabled` 默认 3。
- `ash_renderer/src/render/mod.rs`（+6）：re-export。

---

## 4. 判定线结果（实测口径：release 构建 + 默认轨道机位 `target [0,3,0] / yaw 90° / pitch 5.05° / radius 5`，1600×900，20000 lx）

| # | 判定线 | 目标 | 实测 | 结论 |
| --- | --- | --- | --- | --- |
| ① | 播种接受率 / 半收敛占比 | 新 patch 接受率 ≥ 0.5 且 `update_count == 16` 占比 ≥ 80% | 冷启动：首帧 2386 条全拒（历史未定义，按设计），其后三帧 `86/86`、`26/26`、`10/10`（**100%**）；但"平移 1 m 后"场景 `attempts = 0`（没有新的 patch 分配），无从统计 | ❌ 判据在本场景不适用（机制就位，触发条件不出现） |
| ② | 收敛速度 | 新机位到稳定的 ±10% 需 ≤ 60 帧 | 转身回看后 1.6 s 采样：播种开 `l0 311.5 → 315.5`、关 `311.7 → 316.3`；settled `317.1` vs `316.4`（差 0.2%） | ❌ 无差异 |
| ③ | 无 pop-in | 机位切换后 30 帧 `ΔL > 0.05` 像素 ≤ 0.5%，无覆盖率整块翻转 | 连续两帧逐像素（排除工具窗口）：`max |ΔL| = 0.0`、`> 0.05` 占比 **0.0000%**；转身后 18 帧采样相邻帧最大差 0.84（相对 0.27%），`coverage` 恒 0.9966、`converged_ratio` 恒 1.0 | ✅ |
| ④ | 档位可切 | 四档可切、Medium 与 10.7 收官读数差 < 2%、手改转 Custom | 四档 `gi_stats.settings` 回读逐项等于计划表；`lookup_samples = 7` → `custom`，改回 3 → `medium`；Medium 与"R3 关/开"同 build 对照差 ≤ 1%（噪声内），10.7 收官读数的绝对机位不可复现 | ✅ 档位与 Custom；⚠ 绝对差口径未复现 |
| ⑤ | bounce 分离 | `bounce_alloc = false` 时 patch 数降 ≥ 25%、`bounce_hits` 命中率 ≥ 0.95、`l0_covered_mean` 变化 ±3% | 收敛机位 A/B 两轮：`l0` 320.8/316.8（关）vs 318.2/319.2（开），`patches` 3072–3075 完全一致；冷启动 A/B：两边都是 `2386 → 3045`；`bounce_hits` 32–49、`misses` ~1700——本场景几乎不发生 bounce 申请 | ⚠ 开关分离生效、亮度不漂（±1%），patch 数与命中率无变化 |
| ⑥ | 屏幕解析平滑度 | High(8 样本) 相对 3 样本基线相邻块标准差降 ≥ 30%，与 16 样本参考 MSE ≤ 10% | 视图 14 截图块统计：相邻块差 Medium `0.01225/0.00899`、High `0.01187/0.00875`、Ultra `0.01142/0.00845`（High 比 Ultra 只高 3.8%）；对 Ultra 的 RMSE Medium 0.98%、High 0.94% | ❌ 噪声几乎不随样本数变化（MSE 口径 ✅） |
| ⑦ | 性能 | Medium 的 `scgi_ms` p50 ≤ 基线 + 0.5 ms | `gpu_gi_ms` p50：播种开 2.345 / 关 2.312（+0.033 ms）；最终 Medium `2.054`、Ultra `2.095`；墙钟 p50 16.95 / 16.96 ms | ✅ |
| ⑧ | 回归 | 173 通过 + clippy 零告警 + `gi_gather_test.py` 12/12 + 零 VUID | `cargo test -p ash_renderer --lib` 173 passed；`cargo clippy -p ash_renderer --all-targets` 零 warning；`tools/gi_gather_test.py` 判定线 **12/12**；两轮运行日志 `VUID/VK_ERROR` 命中 0 | ✅ |

### 4.1 为什么 ① ② 达不到：根因不是播种写错了

`patch_alloc` 的"已有 patch"分支每帧都会刷 `heartbeat`，可见区域的 patch 因此不会因为年龄被淘汰；而**新分配只可能发生在刚进入视野的世界 cell 上**，这些位置在上一帧的屏幕里根本不存在（或落在屏外），重投影必然被拒。首帧则因为 1/4 目标尚未初始化而整批拒绝。于是播种的实际触发窗口只有"历史覆盖 + 仍有空 cell"，冷启动第 2–4 帧实测正是 100% 接受，但整屏只有 122/2626 条 patch 拿到种子，对收敛时间没有可观测量。

这条结论要如实留着：Unity 的 1/4 residency 收敛快，靠的是同一套机制加上**高淘汰率**（视野外的 patch 很快被回收并重新分配），本仓库的时序参数下这套机制是"就位但不常触发"。要让它真正兑现判定线，得改缓存生命周期（淘汰/回收策略），那是 9.11 的范围，不在本段。

### 4.2 为什么 ⑥ 达不到：噪声早已被时域和空间滤波吃掉

本场景默认 `temporal_smoothing = 0.85`、`spatial_radius = 3.0`、`denoise_passes = 2`，采样噪声在收敛后已经被抹平到 RMSE ≈ 0.98%。样本数从 3 抬到 8 主要改变**收敛速度**而不是收敛后的噪声，所以块间差只降 3.8%。要让"更多样本 → 更平滑"成立，得先降时域平滑与空间半径（Unity Ultra 的 0.6/8 样本正是这么配的），那是改观感口径的决定，留给后续段。

---

## 5. 口径订正：SCGI 与仅天空探针 IBL 的亮度差是物理预期

10.7 收尾时留了两条亮度判定线（"SCGI 暗部 p50 提升 ≥ 50%"、"多跳开启相对关闭 `l0_covered_mean` 提升 ≥ 25%"），本段一并订正：

- Unity 的 `SAMPLE_GI` 把 `_ScreenSpaceIrradiance` 直接当 `bakedGI` 用（`com.unity.render-pipelines.universal@0f6472166576/ShaderLibrary/GlobalIllumination.hlsl:219-227`），**不做能量补偿**；室内看起来偏暗是遮蔽正确的物理结果，不是缺能量。
- 本仓库实测：`coverage = 0.9966`、`l0_covered_mean ≈ 318`，而仅天空探针 IBL 的 `probe16` 各方向 2400–5200——两者量的不是同一个物理量（前者是"经几何遮蔽后到达该点的辐照度"，后者是"无遮挡天空球的积分"），不该用亮度比当验收判据。
- 因此这两条亮度阈值在 10.8 里**不再作为验收线**，改用 §4-③（无 pop-in）、§4-⑦（性能）、§4-⑧（回归）作为主观观感的护栏。

---

## 6. 与计划的偏离（如实记录）

1. **10.8.1 没有新建"1/4 历史目标对 + 拷贝 pass"**：`alloc` 本就在 `screen_gather` 之前录制，1/4 目标里天然是上一帧终值，直接以只读 storage image 绑定 `SCGI_TARGET_SET_DESC` 的现役双缓冲即可，少一个 pass、少两条绑定、不动 `GI_SET_DESC` 与布局契约测试。代价是历史与"当前帧将被覆盖"的目标共用物理图像——本段依赖 `history_valid` 与"`alloc` 只读、不写这两张图"的时序约束，已在 shader 头注写明。
2. **校验只做最小版**：历史有效 + 覆盖率 > 0 + 量级兜底，没有 Unity 的"上一帧法线同半球 + 平面距离 < 体素边长"，那需要上一帧法线与深度两张历史纹理（计划里的加强版），实测未触发误接受，列遗留。
3. **计数器用 `counters[7]`**（12/13 已被 `EST_PATCHES/EST_SAMPLES` 占用），接受率 = `counters[7] / counters[0]`。
4. **10.8.4 用"块内 16 子像素轮转"替代 `cosSpread = 0.9` 锥采样重加权**：权重仍是 `scgi_geometry_weight`，与 Unity 的余弦加权锥不同族，已在 `gi_lookup.wgsl` 注释与 10.8.4 记录里写明。
5. **默认档位读数的 A/B 口径**：由于 10.7 收官读数的机位与版本不可复现，改用同一 build 的 `patch_seeding` / `bounce_alloc` 开关对照来证明"Medium 默认值不改变读数"。

---

## 7. 材料

- 取证脚本（临时产物，不入库，均在仓库根 `.temp/10.8_verify/`）：`verify.py`（档位/收敛/bounce/视图/性能）、`turn.py`（转身收敛序列）、`boot.py`（冷启动高频采样）、`view14.py`（视图 14 块统计）、`final.py`（连续帧差分 + bounce 两轮 A/B + Medium/Ultra 性能）。
- 读数：`.temp/10.8_verify/report.json`、`turn_report.json`、`boot_report.json`、`view14_analysis.json`、`final_report.json`。
- 截图：`.temp/10.8_verify/{pair_a,pair_b,beauty_medium}.png`、`turn_on_f*`、`turn_off_f*`、`view14_medium/high/ultra.png`。
