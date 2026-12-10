# 10.7 SCGI 表面缓存能量与法线修复

**状态**：🟡 部分收官（2026-12-01）。分支 `goal/10.7`，施工计划见[施工计划：SCGI表面缓存能量与法线修复](施工计划：SCGI表面缓存能量与法线修复.md)，取证记录见[10.7.1 着色器修复与取证](10.7.1-着色器修复与取证.md)。缓存链路的截断（跨桶 miss、心跳回收、空间滤波排斥）已修好，调试视图已可读；但多跳增益与暗部亮度两条量化判定线没达标，SCGI 与“仅天空探针 IBL”的亮度差距主要来自物理遮蔽，不是 bug。

## 改了什么
- `ash_renderer/shaders/common/raytracing.wgsl`：`HitGeometry` 新增 `face_normal = cross(p1 - p0, p2 - p0)`。
- `ash_renderer/shaders/scene/gi/estimation.wgsl`：`hit_radiance` 用几何面法线（翻到入射侧）调 `cache_evaluate`，直接光仍用插值法线；`cache_evaluate` 命中 `rank 1` patch 时刷新 `heartbeat`（闭环 9.10 P1-B3）。
- `ash_renderer/shaders/scene/gi/spatial_filter.wgsl`：`neighbor_usable` 去掉 `rank == 0` 限制，bounce patch 参与并提供空间滤波。
- `ash_renderer/shaders/common/gi_cell.wgsl`：`DEPTH_EDGE_RELATIVE` 0.05 → 0.015；视图 10 色阶区间改为 `E ∈ [16, 8192]`。
- `ash_renderer/shaders/scene/gi/patch_view.wgsl`：视图 14 改为 `c = E·EXPOSURE·4`，再做 Reinhard `c/(1+c)`。
- `ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`：SCGI 替换项乘 `micro_ao = min(occlusion, mix(1, ssao, 0.7))`。
- R3（室内新 patch 种子抑制）未做：修复后种子残留不再是可见问题，读图没看到新 patch 先亮后暗。

## 判定线结果
| 判定 | 结果 | 读数（同进程 A/B，基线 = `main@e0ebaa003`） |
| --- | --- | --- |
| 1 多跳增益 ≥ +25% | ❌ 未达 | `l0_covered_mean` 合计：开/关增益从 **+0.1% → +6.3%**（修复后多跳开 `[406.9, 343.2, 265.6]`，关 `[376.5, 323.2, 255.8]`） |
| 2 二跳命中率 ≥ 85%，无周期清空 | ✅ | 命中率 **0.75–0.86（首采样 0.0）→ 0.989–0.993**；`bounce_misses` 1387 → 98；bounce patch 14466 → 20794 存活 |
| 3 手动曝光 `p50` ≥ +50% | ❌ 未达 | `p50` 0.0081 → 0.0081（mean 0.0114 → 0.0115）；同机位 IBL-only `p50` 0.0533 |
| 4 法线桶一致 | ⚠️ 部分 | 二跳 miss 降到 0.9%，间接证明桶一致；未逐点量 `flat_normal` 夹角 |
| 5 视图 10/14 可读 | ✅ | 视图 10 从整屏饱和黄变成有明暗层次；视图 14 从全黑变为可读的辐照度图 |
| 6 回归 | ⚠️ 既有问题 | `cargo test --lib` 171 过 / 2 败（与 10.6 相同的 `layout_contract_tests`）；`gi_gather_test` 修复后 7–8/12，基线 8/12，失败项 ⑤A/⑤C 两边都失败、⑤B 两次中有一次失败（帧逐字节一致类，判为抖动）；① 孤立平面 SCGI/IBL 比值 1.64 → 1.22（仍超 ±5%）；零 VUID |

> **2026-12-10 更正**：判定 6 记的「① 孤立平面 SCGI/IBL 比值 1.64 → 1.22（仍超 ±5%）」中的 1.22 是 **SSAO 打开**时的显示比，根因在 SSAO 样本视深比较（详见 [10.2 README §2026-12-10 补修](../10.2-SSAO/README.md)），不在 SCGI 能量。修后开阔平原 SSAO 开/关显示比回到 0.993–1.000；同日复跑 `gi_gather_test`，① 的「关 SSAO 比」判据 IBL 131.00 / SCGI 130.53 → **0.9964–0.9973 通过**，② 能量锚 E=πL 通过，③ 常量天空锚通过。能量口径（`l0_covered_mean`、多跳增益等）读数不受本修复影响。

## 为什么还是比 IBL 暗
- `ibl.diffuse` 是**不考虑几何遮挡的**室外天空辐照度（水平方向约 5000），SSAO 只能压掉局部接触阴影。Sponza 走廊里 92% 的缓存射线打到墙和顶棚，只有约 8% 能看到天空，所以 SCGI 读数（约 340）低一个量级是正确的遮蔽结果。
- 在自动曝光下差距明显变小：SCGI 全开时 `p50` 0.030，IBL-only 为 0.037（`.temp/10.7_verify/montage_auto.png`）。
- 多跳增益只有 +6%：反弹面平均 albedo 约 0.25，周围的缓存 E 本身也很低，所以二次反弹能量有限。+25% 的阈值是立案时估计的，缺少物理依据。下一步如果要把阳光地面亮带的反弹做得更亮，需要单独立项：太阳直射命中点改用更高质量的阴影查询，并检查 `estimation` 的余弦折叠系数。
