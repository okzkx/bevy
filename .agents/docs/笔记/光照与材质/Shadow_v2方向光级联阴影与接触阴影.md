# Shadow v2：稳定级联方向光阴影、硬件 PCSS 与接触阴影

> 适用版本：`ash_renderer`（12.4 阴影全量优化收官版）｜源码落点：`ash_renderer/src/render/passes/shadow/`、`ash_renderer/shaders/scene/shadow/`、`ash_renderer/shaders/common/shadow.wgsl`。

## 1. 为什么传统 CSM 在大场景又慢又抖

传统四级联 CSM 落地大场景（如 345 m 城市街区）通常会同时踩中五类结构性坑：

1. **动态远裁击穿 Texel Snapping**：拿“相机视角内最远物体深度”当 `far` 会让每级联半径随相机旋转实时伸缩，texel 尺寸逐帧变化，任何对齐公式都会失效，表现为整屏阴影边缘爬行（Shimmering）。
2. **单缓冲跨帧停顿**：`MAX_FRAMES_IN_FLIGHT = 2` 下若每帧覆写同一张 `c0` 深度图，帧 N+1 的 `EARLY_FRAGMENT_TESTS` 被迫阻塞等待帧 N 的 `FRAGMENT_SHADER` 采样完毕，双帧并行直接串行化。
3. **软件全屏 PCSS 掩藏高耗时**：用 `textureLoad` 手写 32～64 tap 循环且塞进延迟合成 pass，既放弃了 GPU 纹理单元原生 2×2 硬件比较滤波（PCF），又让天空与背光像素跟着跑分支。
4. **无 `depthClamp` 的 350 m 长管**：为防止高处屋顶/树冠被近太阳面裁掉，被迫把光盒近面拉到场景最高点，导致 `c0` 深度精度被稀释 5× 以上，低仰角日落时 Acne 与 Peter-Panning 无法兼得。
5. **单级联 `MASK` 与硬切级联**：仅 `c0` 做 mip-0 alpha 裁切导致树影在 9 m 处从精细镂空突变成实心大黑块（F29）；无过渡与无远距淡出导致地面出现硬切线和消失悬崖（F30）。

## 2. Shadow v2 核心设计（五根支柱）

### 2.1 解析稳定级联 + `depthClamp` 紧深度盒

- **固定有效覆盖远距**：`effective_shadow_distance` 仅由档位配置与场景静态包围盒决定，与相机位姿完全解耦。
- **解析最小外接球**：对每个 PSSM 视锥切片 `[d0, d1]` 解析计算最小包围球半径并向上量化到 `1/16 m`，叠加世界原点锚定 texel snapping，保证任意旋转与平移下 `texel_world` 与 `splits` 严格恒定（120 帧漂移 `0.000000`）。
- **硬件 `depthClamp` 紧深度盒**：深度投影 `[z_bottom, z_top]` 紧贴接收球 + 局部投射体裕量（15° 日落下 `c0` 精度提升 5.7×），同时仅将剔除用 `cull_planes[5]` 推至场景顶，确保高处投射体进入光栅器并被硬件钳位至 `z = 1.0`（reverse-Z 最近深度）而不丢影。

### 2.2 5 层 `D16_UNORM` 深度数组与两级缓存调度

- **5 层组织**：单张 `texture_depth_2d_array`（Medium `1536²×5 D16_UNORM = 22.5 MiB`，较 4 张 `D32` 省 29.5 MiB）：
  - `layer 0 / 1`：ping-pong 双缓冲 `c0`。**关键不变式**：仅在 `(dirty_mask & 1) != 0` 时翻转 `active_c0_layer ^= 1`。这样静态跳过帧始终读到最近有效 `c0`，而脏帧始终写入上一在飞帧未读的对端层，可安全使用 `src_stage = TOP_OF_PIPE` 消除跨帧 WAR 停顿。
  - `layer 2 / 3 / 4`：持久缓存 `c1..c3`，仅脏层录制 `FRAGMENT_SHADER` WAR 屏障，干净层零屏障零写入。
- **两级缓存调度（`ShadowCacheState`）**：
  - 全静态帧：`dirty_mask = 0`，跳过 ② 剔除组装与 ③ 深度光栅化（`gpu_shadow_ms ≈ 0.002 ms`）。
  - 动态相机：`c0` 每帧刷新；`c1..c3` 加外扩安全裕量（`1.10×～1.14×`），越界立即刷新，否则每帧至多轮转 1 个超期远级联，平摊峰值（Emerald 120 帧移动 `c2/c3` 跳过率 82%～83%）。
  - 太阳转动、场景脏集非空、投影或配置变更、`force_update = true` 时当帧全 4 级联即时失效刷新。

### 2.3 独立单趟剔除与真无 FS 光栅化

- `shadow_build.wgsl` 脱离主相机 `cull.wgsl`，仅对 `dirty_mask` 置位级联单趟完成世界 AABB 推导、六平面剔除、分级亚 texel 小投射体剔除（`c1..c3` 分别按 `1× / 2.5× / 5×` 缩放，Ultra 置 0 关闭）、光空间 LOD 与原子压缩写入。
- 不透明管线移除空 `fs_main`（`entries = &[vs_main]`），利用 `MaterialRecord` offset 60 既有填充位传递 `MATERIAL_FLAG_DOUBLE_SIDED`，默认启用硬件 `CullModeFlags::BACK` + 硬件 reverse-Z `depth_bias [-1.25, -1.75, clamp=-0.01]`。
- `MASK` 管线按档位覆盖 `c0..c2`（Medium/High 默认 `c0+c1`），在 `shadow_write_mask.wgsl` 一致控制流内以 `textureSampleBias(..., -0.5)` 做自动导数 mip 采样，根治 F29 远近割裂与高频闪烁。

### 2.4 独立全屏 `ScreenShadow`、硬件 PCSS v2 与接触阴影

- 拆出 ④.65 全分辨率全屏 pass 输出 `R8_UNORM` `ShadowMask`（1600×900 仅 `1.37 MiB`），由 `gbuffer_composite` `set7` 单次 `textureLoad` 直读；关档绑定 1×1 白 `dummy`（值 1.0），零分支逐位恒等。
- **物理 PCSS v2**：绑定硬件 `sampler_comparison`（`CompareOp::GREATER_OR_EQUAL` + `LINEAR`），以太阳物理角半径 `tan(sun_angular_radius)` 驱动世界尺度 blocker 搜索与半影半径，叠加全亮/全遮挡双端早退与基于一致控制流 `dpdx/dpdy` 的 RPDB 斜率偏置；Medium 全屏仅 `0.35 ms`。
- **F30 闭环**：Low/Medium 采用 IGN 蓝噪声抖动单采样级联过渡（过渡带零翻倍），High/Ultra 采用双级平滑混合，叠加末级 12% 远距平滑淡出。
- **屏幕空间接触阴影**：对中近距（≤ 28 m）受光像素沿太阳方向做短步进（0.25 m）深度测试 + 厚度阈值与屏幕边缘衰减，仅 `+0.09 ms` 即显著增强厘米级接地感。
- **半透明接影**：`transparent_forward` 通过 `set5` 做 4-tap 硬件比较采样，遵循同一开关与远距淡出。

### 2.5 四档画像、可视化调试与可选 RT 真值后端

- 四档画像（Low / Medium / High / Ultra）与范围表 `SHADOW_PARAM_RANGES` 为 egui 与 BRP 唯一真源；三种调试视图（`Cascades` / `Mask` / `MapSlice`）激活时帧循环自动锁定中性曝光 `1.0` 并跳过 SSR。
- 可选实验性 RT 太阳阴影后端（`screen_shadow_rt.wgsl`）复用 TLAS + `trace_occluded_masked` 直写同一张 `R8_UNORM` `ShadowMask`（跳过 CSM ②③），支持与 CSM v2 同屏无缝 A/B 对照验证物理正确性。
