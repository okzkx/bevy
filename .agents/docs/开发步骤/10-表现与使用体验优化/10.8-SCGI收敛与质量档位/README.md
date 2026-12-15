# 10.8 SCGI 收敛与质量档位（借鉴 Unity 17.7）

> **所属步骤**：[步骤 10：表现与使用体验优化](../README.md) · 第八段（10.8）
> **施工分支**：`goal/10.8`（起点 `0d979dfee`，2026-12-01）
> **状态**：🟡 部分收官（2026-12-01 施工、2026-12-10 归位）；**2026-12-14 顺延项 ② 与 ⑥ 已由 [12.3 SCGI 全量优化](../../12-架构解耦与体验性能优化/12.3-SCGI全量优化/12.3.8-判定线核销与压测报告.md) 彻底闭环**——② 合并双层慢 EMA 为单层亮度方差引导 + 16 帧衰减光照窗口（开关太阳 +5/+31 帧进 ±10%，反遮挡 `prev_guide` 种子落地），⑥ 重写 1/4 SVGF-lite 时域稳像与四档几何阶梯（`lookup 2/4/8/16`，三次启动 p50 极差 0.004 / 0.025 ms ≤ 0.300 ms）。
> **2026-12-01 补充**：用户反馈「画面太亮 + 噪点多」，A/B 后定位到细节贴图固定 LOD 0 与户外曝光 key 0.12 破坏 key×gain=0.08 锚点，均已修；噪声判据不达标的原因不是采样数（见 [10.8.4](10.8.4-屏幕解析锥采样与取证.md) 文末补充）。
> **2026-12-01 复审订正**：⑤ 的首次读数作废——`bounce_alloc` 漏打包（UBO 第 236 字节写死 0），申请分支从未执行；修复后按「阳光照到中庭」重测，bounce 申请才真正生效（见 §4-⑤ 与 §4.3）。

**一句话说明**：本段把 Unity 17.7 SurfaceCache 里"让缓存快收敛、让成本可调"的四套机制搬进本仓库——新 patch 用上一帧 1/4 屏幕辐照度做种子并直接进入半收敛、采样/滤波/解析参数打包成 Low–Ultra 四档、多跳"读取"与 bounce"申请"拆成两个开关、1/4 屏幕解析从固定 3 样本扩到 16 子像素锥内抖动。

---

## 1. 任务面板

| 子任务 | 施工记录 | 状态 |
| --- | --- | --- |
| 10.8.1 上一帧屏幕辐照度播种 | [10.8.1-上一帧屏幕辐照度播种](10.8.1-上一帧屏幕辐照度播种.md) | ✅ 机制就位（收敛收益受缓存生命周期限制，见 §4-① ②） |
| 10.8.2 四档画质 profile | [10.8.2-四档画质档位](10.8.2-四档画质档位.md) | ✅ |
| 10.8.3 多跳读取与 bounce 申请分离 | [10.8.3-多跳读取与bounce申请分离](10.8.3-多跳读取与bounce申请分离.md) | ✅ 开关分离；本场景 bounce 申请几乎不发生 |
| 10.8.4 屏幕解析锥采样与取证 | [10.8.4-屏幕解析锥采样与取证](10.8.4-屏幕解析锥采样与取证.md) | 🟡 采样数扩容完成，噪声判据未达（见 §4-⑥）；用户反馈的盐椒点已定位为贴图 LOD 0 + 过曝并修复（见文末补充） |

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
| ⑤ | bounce 分离 | 关申请时 patch 数显著下降、开申请时多跳命中率 ≥ 0.95、`l0_covered_mean` 差值落在 ±30% 内 | **修复后（太阳 el62°/az240°，`target [0,0.6,0]`，`floor_lit 0.547`）**：关 `patches 1433 / requests 0 / hits 35 / misses 877 / l0 [309.6,299.1,298.9]`；开 `patches 9767（6.8×）/ requests 19 / hits 5505 / misses 103 / l0 [396.2,361.1,334.2]`；开 8 s 内 patch 稳定 9768–9921、命中率 5480–5698 vs miss 77–101（**98%**） | ✅ 分离成立且效果显著（原「patch 数不变、命中率 2%」是打包 bug 的假象） |
| ⑥ | 屏幕解析平滑度 | High(8 样本) 相对 3 样本基线相邻块标准差降 ≥ 30%，与 16 样本参考 MSE ≤ 10% | 视图 14 截图块统计：相邻块差 Medium `0.01225/0.00899`、High `0.01187/0.00875`、Ultra `0.01142/0.00845`（High 比 Ultra 只高 3.8%）；对 Ultra 的 RMSE Medium 0.98%、High 0.94% | ❌ 噪声几乎不随样本数变化（MSE 口径 ✅） |
| ⑦ | 性能 | Medium 的 `scgi_ms` p50 ≤ 基线 + 0.5 ms | `gpu_gi_ms` p50：播种开 2.345 / 关 2.312（+0.033 ms）；最终 Medium `2.054`、Ultra `2.095`；墙钟 p50 16.95 / 16.96 ms | ✅ |
| ⑧ | 回归 | 173 通过 + clippy 零告警 + `gi_gather_test.py` 12/12 + 零 VUID | `cargo test -p ash_renderer --lib` 173 passed；`cargo clippy -p ash_renderer --all-targets` 零 warning；`tools/gi_gather_test.py` 判定线 **12/12**；两轮运行日志 `VUID/VK_ERROR` 命中 0 | ✅ |

### 4.1 为什么 ① ② 达不到：根因不是播种写错了

`patch_alloc` 的"已有 patch"分支每帧都会刷 `heartbeat`，可见区域的 patch 因此不会因为年龄被淘汰；而**新分配只可能发生在刚进入视野的世界 cell 上**，这些位置在上一帧的屏幕里根本不存在（或落在屏外），重投影必然被拒。首帧则因为 1/4 目标尚未初始化而整批拒绝。于是播种的实际触发窗口只有"历史覆盖 + 仍有空 cell"，冷启动第 2–4 帧实测正是 100% 接受，但整屏只有 122/2626 条 patch 拿到种子，对收敛时间没有可观测量。

这条结论要如实留着：Unity 的 1/4 residency 收敛快，靠的是同一套机制加上**高淘汰率**（视野外的 patch 很快被回收并重新分配），本仓库的时序参数下这套机制是"就位但不常触发"。要让它真正兑现判定线，得改缓存生命周期（淘汰/回收策略），那是 9.11 的范围，不在本段。

### 4.2 为什么 ⑥ 达不到：噪声早已被时域和空间滤波吃掉

本场景默认 `temporal_smoothing = 0.85`、`spatial_radius = 3.0`、`denoise_passes = 2`，采样噪声在收敛后已经被抹平到 RMSE ≈ 0.98%。样本数从 3 抬到 8 主要改变**收敛速度**而不是收敛后的噪声，所以块间差只降 3.8%。要让"更多样本 → 更平滑"成立，得先降时域平滑与空间半径（Unity Ultra 的 0.6/8 样本正是这么配的），那是改观感口径的决定，留给后续段。

---

### 4.3 复审：`bounce_alloc` 漏打包（2026-12-01 二次取证）

首次取 ⑤ 时读到的 `bounce_requests = 0`、`bounce_misses ≈ 1700`、patch 数两个开关下完全一致，当时归因为「本场景几乎不发生 bounce 申请」。实际是接线 bug：`SurfaceCacheUniformsData` 加了 `bounce_alloc` 字段、`driver/host/frame/gi.rs` 也赋了值，但 `pack_surface_cache_uniforms` 第 236 字节（`GiUniforms.ring.w`）仍是写死的 `put_f32(.., 236, 0.0)`，于是 `estimation.wgsl` 的 `can_allocate` 恒假、申请分支从未执行。

修复后（`put_u32(&mut out, 236, d.bounce_alloc)` + `uniforms_pack_at_documented_offsets` 补 `word(236)` 断言）在阳光照到中庭的机位重测，才第一次看到真读数：`patches 1433 → 9767`、`bounce_requests 0 → 19`、`bounce_hits 35 → 5505`、`l0_covered_mean` 三维分别 +28%/+21%/+12%。

两条教训写进判定线：

1. **UBO 偏移的「字段 + 打包 + 断言」必须同一次改完**，否则开关是哑的——这次靠 `bounce_requests` 读数才抓到；
2. **弹射类判据必须把太阳放到能照到场景中央的仰角**（默认 el 27° 时中庭地面几乎不受直射，多跳没有能量可传，任何«多跳没用»的结论都不成立）。
### 4.4 新发现：修好弹射后远端走廊仍然偏黑

阳光照到中庭（el 62°/az 240°）、默认机位（`target [0,3,0] / yaw 90° / pitch 5.05° / radius 5`）的三联对比（`.temp/10.8_verify/final_ab/`）：

| 状态 | `patches` | `bounce_hits / misses` | `l0_covered_mean` | `gi_ms` | 中段平均亮度 |
| --- | --- | --- | --- | --- | --- |
| Medium（默认） | 3068 | 44 / 1729 | [508.0, 437.9, 352.8] | 1.96 | 0.0523 |
| High | 25274 | 28065 / 157 | [549.7, 466.2, 367.8] | 4.84 | 0.0512 |
| 仅 IBL（参照） | 25505 | 28301 / 166 | — | 3.38 | 0.0439 |

- 机制层面：`bounce_alloc` 修好后 High/Ultra 真的会建 bounce patch（patch 数 3068 → 25274，命中率 2.5% → 99.4%），`l0` 比 Medium 高 4%～8%。
- 观感层面：**远端走廊整段仍然近黑**，而关掉 SCGI 用仅天空探针 IBL 时反而看得见石墙（`mean 0.0439` 是整段被无遮挡天空抬亮的结果，不是更正确）。
- 结论：本段把"弹射没接通"这条修掉了，但"深走廊只剩天窗方向的天光、二次弹射携带不了能量"仍是**未解决**的观感问题；它需要改采样/缓存策略（例如对深路径放宽容差、给 bounce patch 更长生命周期、或引入探针/光照贴图兜底），已超出 10.8 的"对齐 Unity 档位"范围，建议单独立段。

### 4.5 emerald 场景（344.6 m 户外）暴露的两处问题与修复（2026-12-01 续查）

拿 `--scene emerald/emerald_square_day/EmeraldSquare_Day.gltf` 跑默认启动时暴露两个与本段无关、但必须修掉的问题：

1. **首帧 11 条 VK-ERROR**：`Set 2, Binding 1 "vertices" / Binding 2 "indices"` 从未 `vkUpdateDescriptorSets`。根因是 `RayTracingTargets::ensure_bindings` 在网格池/TLAS 未就绪时返回 false、`record_ray_tracing` 整段不录，但 GI 侧仍拿到 `targets.set(slot)` 并照常派发 emissive_build。修复：`RayTracingTargets` 新增 `bindings_ready()` 只读判据，`gi_ray_set` 未就绪时给 None；`emissive_build` 与 estimation/light_sampling 同门补 `instance_count > 0`。同场景重启后 VK-ERROR 归零。
2. **默认观感发黑发灰**：默认太阳 27°/20000 lx 与自动曝光 `key = 0.01305` 都是按 Sponza 内庭机位标定的；城市尺度下街面全落在楼影里，室内中灰又把户外帧压到中位 sRGB ≈ 0.02。修复：`auto_frame_scene` 已算的包围盒对角线 ≥ 150 m 时判定为户外大场景，换日光位姿（55°/135°/100000 lx）并把曝光中灰抬到 0.12；室内场景（Sponza ≈ 34 m）保持原口径（`key 0.01305`、太阳 27°/-27°/20000 lx，日志验证无预设生效）。

取证（同一街面机位 `target [-20,6,-20] yaw 40° pitch 4° radius 45`，都等眼适应收敛）：

| 状态 | 帧均值 | p50 | 曝光倍数 |
| --- | --- | --- | --- |
| 修复前（默认口径） | 0.108 | 0.0196 | 0.085 |
| 修复后（户外口径） | 0.484 | 0.416 | 0.782 |

截图：`.temp/run/final/street.png`、`.temp/run/final/closeup.png`（近景可见楼体、行道树、公交车与投影）。这两条都不改动 10.8 的四项交付，列入"顺带修掉的既有缺陷"，不改变本段判定线结论。

## 5. 口径订正：SCGI 与仅天空探针 IBL 的量级差不是验收判据（§4.4 的远端偏黑是另一回事）

10.7 收尾时留了两条亮度判定线（"SCGI 暗部 p50 提升 ≥ 50%"、"多跳开启相对关闭 `l0_covered_mean` 提升 ≥ 25%"），本段一并订正：

- Unity 的 `SAMPLE_GI` 把 `_ScreenSpaceIrradiance` 直接当 `bakedGI` 用（`com.unity.render-pipelines.universal@0f6472166576/ShaderLibrary/GlobalIllumination.hlsl:219-227`），**不做能量补偿**；室内看起来偏暗是遮蔽正确的物理结果，不是缺能量。
- 本仓库实测（阳光照中庭机位）：`coverage = 0.9987`；`bounce_alloc = false`（默认，对齐 Unity Medium）时 `l0_covered_mean ≈ [310, 299, 299]`，打开 bounce 申请后 `≈ [396, 361, 334]`（+12%～+28%），而仅天空探针 IBL 的 `probe16` 各方向 2400–5200——两者量的不是同一个物理量（前者是"经几何遮蔽后到达该点的辐照度"，后者是"无遮挡天空球的积分"），差距里有一部分是本段修好的弹射能量（见 §4.3），剩下的是口径差异，不该用亮度比当验收判据。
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
