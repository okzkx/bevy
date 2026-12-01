# 10.6 SSR 高光亮斑与能量修复

**状态**：✅ 收官（2026-12-01）。分支 `goal/10.6`，施工计划见[施工计划：SSR高光亮斑与能量修复](施工计划：SSR高光亮斑与能量修复.md)，取证记录见[10.6.1 着色器修复与取证](10.6.1-着色器修复与取证.md)。

## 改了什么
- `ash_renderer/shaders/scene/reflection/ssr.wgsl`：步进未命中屏幕几何时直接 `none_hit()`，删除室外 `sky_radiance` 回退（R1）；步进入口新增 `ssr_roughness_2x2`，用右/下邻像素法线差近似 Toksvig 方差撑开粗糙度后再走 `roughness_cutoff` 门控（R3 步进端）。
- `ash_renderer/shaders/scene/reflection/reflection_composite.wgsl`：命中色乘 split-sum 第二项 `f_env = F0·A + B`（R2），被替换的 IBL 高光同式重算；目标像素 `p_ibl` 软门控 `saturate(1 − p_ibl/0.35)`（R3 合成端）。
- `ssr_resolve.wgsl` 未改（R4）：R1 后未命中不再伪装成 24 m 命中，静止相邻帧差 `>0.05` 的像素为 0，无需改时域结构。

## 判定线结果
| 判定 | 结果 | 读数 |
| --- | --- | --- |
| 1 关档恒等 | ✅ | `ssr_stats` 关档 `enabled:false, hit_ratio:null`；shader 未改关档路径（关档不录本段） |
| 2 Sponza 室内亮斑 | ✅ | `ΔL>0.15`：22,196 px → **0 px**；`ΔL>0.30` 0 px；SCGI 开同为 0 px；读图花盆/帷幕无白点 |
| 3 10.3 金属镜面标定 | ✅ | P1 `hit_ratio 0.068 / mean_w 0.056`，球体在镜面地砖上的倒影清晰（f0≈0.9 下 f_env≈1） |
| 4 粗糙度门控 | ✅ | `cutoff 0.01 → hit_ratio 0.0` |
| 5 性能 | ✅ | `ssr_ms` p50 0.87 ms（≤1.5 ms） |
| 6 构建/测试 | ⚠️ 既有问题 | `cargo test --lib` 171 过 / 2 败（`layout_contract_tests` 阴影集 storage 18→20，10.4 引入）；clippy 5 条报错均在 `reflection.rs/frame.rs/ssr_pass.rs/targets.rs`，本段没改这些文件 |
