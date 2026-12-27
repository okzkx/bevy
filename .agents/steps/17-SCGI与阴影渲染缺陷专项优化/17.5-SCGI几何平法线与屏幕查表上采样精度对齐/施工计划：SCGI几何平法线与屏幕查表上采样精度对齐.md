# 施工计划：SCGI 几何平法线与屏幕查表上采样精度对齐

本计划专攻 SCGI 屏幕侧从几何平法线重建、级联过渡带播种、1/4 分辨率查表打散到全分辨率双边上采样的全链精度缺陷——落地 Unity 同款 9-tap 二阶 NDC 线性外推全分辨率平法线共享图、破除级联过渡带模 2 奇偶锁死、恢复切平面与法线锥抖动查表及可见性过滤、根治室内 `cov < 1` 漏入室外晴空蓝光，并修正上采样半像素错位、曲面 `nd^8` 阶梯与 24× 重复全局纹理读，为高质量光照细节提供锐利干净的屏幕重建通道；本段不改动路径追踪估计内核与 BLAS 选档（归 `17.6`），不调整高档位体素分辨率与动态门控（归 `17.7`）。

> 状态：**⬜ 待开工（2026-12-27 已立案）** ｜ 所属步骤：[步骤 17 README](../README.md) ｜ 段入口：[17.5 README](README.md) ｜ 五段总纲：[SCGI 对照 Unity URP 深度优化五段拆解](../施工计划：SCGI对照Unity-URP深度优化五段拆解.md)

---

## 一、当前现状核实（2026-12-27 源码实查）

1. **5-tap `flat_normal` 在轮廓边与掠射面大面积退回法线贴图（属实）**：`cell.wgsl:191-215` 仅在视口最外 1 像素允许单边差分，内部像素只要左右或上下任一侧深度差超 `1.5%` 即返零，被 `compression.wgsl:29-33` 与 `patch_alloc.wgsl:205-221` 回退为带高频凹凸的 `normal_raw`，导致长走廊斜墙、柱边与门框按凹凸贴图乱跳 16 方向桶；`< 1.5%` 的细台阶被中心差分横跨算出 45° 伪法线；同时 `upsample.wgsl:54-62` 每全屏像素重复做 4 次矩阵反投影。
2. **级联过渡带模 2 奇偶锁死（属实）**：`lookup.wgsl:98-100` 的 `(frame * 7) % 16` 恒与 `frame & 1` 同奇偶，导致 `patch_alloc.wgsl:233-235` 在占级联球体积 31.9% 的 `[0.88R, 1.0R]` 过渡带内，所有奇像素列（含 `screen_guide` 固定参考点 `(1, 1)`）只跑奇帧次粗级联、永远播不到细级联。
3. **屏幕查表退化且室内漏室外晴空（属实）**：`screen_gather.wgsl:205-288` 在中心 `!reference.usable` 时直接早退写 `coverage = 0`；`if (push.samples >= 2u)` 写死 2×2 确定性插值，令 `lookup_samples = 2/4/8/16` 全程等价且零法线锥抖动（圆柱/拱门现 16 桶折面色带），且不检查 `rank == 0` 导致薄墙背面 bounce 漏入屏幕；`denoise`/`upsample` 把内部空邻居计入 `attempted_weight` 压低 `cov`，合成端 `gbuffer_composite.wgsl:168, 171` 直接向暗室混入未受 `outdoor_sky_gate` 门控的 100% 露天晴空漫反射与高光。
4. **上采样半像素偏移、曲面断裂与缺共享缓存（属实）**：`screen_guide.wgsl:32` 取 `(1, 1)` 子像素（中心 `4*low + 1.5`），`upsample.wgsl:68` 却按 `4*low + 2.0` 算双线性权重（恒偏 0.5px）且全程未读 `guide_phase`；沿用 `nd^8` 权重配坍缩单点最近邻 `best_low`，在圆柱/倒角产生 4×4 马赛克台阶；无 `var<workgroup>` 缓存每线程最多 24 次全局 `textureLoad`。

---

## 二、分任务施工方案（1:1 对应独立提交）

### `17.5.1` 落地 9-tap 二阶 NDC 外推全分辨率 `FlatNormalResolution` 共享图

1. 对齐 Unity `URP/FlatNormalResolution.compute:35-115` 实现全分辨率 9-tap 十字邻域（`±1, ±2`）二阶 NDC 线性外推 `extrap = 2 * d_near - d_far` 单边择优平法线重建（适配 Vulkan Reverse-Z，处理天空 `d <= 0` 边界与 `face_forward` 朝向）。
2. 在 `GiTargets`（`targets.rs`）中增加 1 张全分辨率 `RGBA8_SNORM` 几何平法线纹理与轻量 `flat_normal_resolve` 计算通道（排在 `PatchAlloc` 之前、G-Buffer 之后），供 `patch_alloc`、`screen_guide`、`upsample` 与 `patch_view` 统一一次读取，彻底免去全屏重复 4× 矩阵反投影（仅正负近邻全为天空的 1px 孤立细丝才回退 `normal_tex`）。

### `17.5.2` 解除级联过渡带奇偶帧播种模 2 锁死

1. 修改 `patch_alloc.wgsl:233-235`：将 `(push.frame_index & 1u) == 1u` 替换为与 `resolve_cascade_dithered` 同分布的 `gi_ign(vec2f(low_coord), push.frame_index) < t`（或按 16 帧周期翻转异或低分棋盘格），彻底打破与 `seed_subsample` 的模 2 共振。
2. 补齐纯数学单测验证全部 16 个子像素在过渡带内均能均匀覆盖细/粗双侧级联。

### `17.5.3` 升级 `screen_gather` 抖动查表、可见性过滤与室内空洞隔离

1. 改造 `screen_gather.wgsl` 对齐 Unity `ScreenResolveLookup.compute:53-141`：中心 `reference` 仅赋予 `0.01` 保底权重且中心 miss 不早退；按真实 `push.samples`（Low 2 / Med 4 / High 8 / Ultra 16）循环执行切平面蓝噪/Kronecker 抖动 + 小锥角法线抖动（`cos_spread ≈ 0.90~0.94`），同步消除 45° 斜面跨层断裂与曲面 16 桶折面带；抖动样本强制校验 `(patch_statistics[slot].state & 0xFFu) == 0u`（`rank == 0`）与共面距离防薄墙穿漏。
2. 在 `denoise.wgsl` 与 `upsample.wgsl` 严格分离“内部有效样本掩码”与“体积外缘淡出 `outer_volume_fade`”：内部未命中空邻域（`sample_l0.w == 0`）直接跳过不计入 `attempted_weight`；在 `gbuffer_composite.wgsl:168-175` 将 `outdoor_sky_gate` 提到 `cov > 0` 之外保护极少数全空像素不向暗室倒灌露天晴空漫反射与高光。

### `17.5.4` 修正上采样亚像素对齐、曲面权重、共享内存缓存与三场景验收

1. 统一 `screen_guide` 代表子像素与 `upsample.wgsl:68` 的分数坐标公式（对齐 `(1, 1)` 用 `(vec2f(pixel) - 1.0) * 0.25`，或统一定在 `(0, 0)` 用 `vec2f(pixel) * 0.25` 零偏移），清理跨 4 个着色器的 `guide_phase` 死写链（或在剪影处消费之）。
2. 为 `upsample.wgsl` 拆出专用上采样双边权重：法线幂次从 `nd^8` 降至线性 `max(0.0, dot)`（或 `nd^2`），对有效邻域加 `+ 0.01 * bilinear[i]` 平滑兜底取代硬跳变 `best_low`，并引入 `8×8` 工作组 `3×3` `var<workgroup>` 低分预取解压缓存降低全局纹理带宽。
3. 在 Sponza（拱门/柱边/长走廊砖墙）、Zero Day（细金属管道/门框/暗室角落）、Emerald Square（街区剪影与弧面）跑完 `PrintWindow` 视觉放大对照、全仓单测与零告警验收。

---

## 三、验收标准草案（判定线）

1. **边缘与掠射墙面无噪斑**：Sponza 长走廊斜墙、柱边、窗框与 Zero Day 门框在普通成图及 `view = 14` 中无因法线贴图回退引起的锯齿噪斑与方向桶乱跳。
2. **曲面光滑无 16 桶折面与 4×4 台阶**：圆柱、拱门、汽车/管道曲面上消除硬方向桶色带与 4×4 马赛克，`lookup_samples` 四档切换可测出真实差异。
3. **暗室零蓝天闪斑且性能持平/更优**：Zero Day 暗室转镜与边角无露天晴空漫反射/高光漏块；`upsample` LDS 缓存对冲新增 `flat_normal_resolve` 耗时，整帧耗时无回退；全仓单测/0 告警/116 BRP 全绿。

---

## 四、边界（本段明确不做）

- 不改路径追踪估算、局部光重连接/RIS、自发光采样与 BLAS LOD 选档（归 `17.6`）。
- 不改 High/Ultra `res` 分辨率、轮转步长、动态门控或 `Defrag`（归 `17.7`）。
- 不引入速度缓冲/TAA（归 `19.6`），不改 Bevy 上游源码。
