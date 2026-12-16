# Filament 源码参考：色调映射与色彩分级

在 Sponza 场景的同一个机位做过一次对比取证：关掉光照直接输出贴图原色（unlit）时，暖沙色墙面的饱和度约 23%，说明资产本身并不发灰；打开光照后，受光面变成了接近中性灰白的 `(221, 220, 219)`，饱和度跌到只剩约 1%；就算关掉 ACES 色调映射直接截断输出，饱和度也只回升到约 14%。

顺着这组数字往下查，发灰的主因其实在**曝光落点过高**，色调映射曲线只是次因：当时 `EXPOSURE = 0.00032` 把白墙推到了约 `1.7` 的 HDR（高动态范围，允许亮度超过 1.0 的线性光照空间）亮度，整片受光墙面都一头扎进了曲线压缩最猛、去饱和最狠的高光“肩部”。把曲线换成完整版 ACES 并把曝光重校到 `0.00016` 之后，直射中灰落在约 `0.25`、白墙落在约 `0.85`，正常受光面回到线性响应段，色彩才恢复过来。

**Filament 画面不发灰靠的是三层设计：完整版十步 ACES 拟合曲线、可选的 EVILS 亮度缩放（只压亮度、不改色相和色度比例），以及把整条调色链预烘焙进 32³ 3D LUT（三维查找表）；其中最关键的是把正常受光面的曝光放回曲线线性段，而不是拿高光肩部去兜底普通漫反射表面。**

## 改造前的基线：裸逐通道拟合 + 偏高曝光

在 8.6 段升级色调映射之前，`ash_renderer` 的输出链存在两个明显短板：

- **只用了逐通道近似曲线**：当时后处理着色器（现位于 `ash_renderer/shaders/post/present_tonemap.wgsl` 的 `aces_narkowicz`）使用的是 Narkowicz 2015 拟合公式，直接对 Rec.709 / sRGB 的 R、G、B 三个通道各自套用同一条曲线：

$$
f(x) = \frac{x(2.51x + 0.03)}{x(2.43x + 0.59) + 0.14}
$$

  在 Filament 源码（`filament/src/ToneMapper.cpp`）里，作者明确把这类式子标注为 “legacy fit of ACES in Rec.709”，只拿它当亮度对照参考，并不在正式画面里裸用。因为三个通道各压各的，最亮的那个通道先撞进压缩区，其余通道继续往上涨，结果必然是**色相偏移加上高光洗白**。
- **曝光锚点落在高光肩部**：当时延迟合成着色器（现位于 `ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`，曝光常量现已抽到 `ash_renderer/shaders/common/brdf.wgsl`）采用 `EXPOSURE = 0.00032`，原本是为了把白墙约 `1.7` 的亮度塞进肩部不截断，防止整屏顶白，结果反而让大部分受光墙面都落在了斜率只有约 `0.12` 的重度去饱和区。

## Filament 的色调映射算子家族与完整版 ACES 十步流程

Filament 的查看器（`libs/viewer/include/viewer/Settings.h`）提供了九种色调映射算子：`LINEAR`、`ACES_LEGACY`、`ACES`、`FILMIC`、`AGX`、`GENERIC`、`PBR_NEUTRAL`、`GT7` 和 `DISPLAY_RANGE`，默认选项是 `ACES_LEGACY`。

这里有一个很容易看错的事实：**Filament 里的 `ACESLegacyToneMapper` 并不是上面那条简陋的 Narkowicz 拟合**。它和正式的 `ACESToneMapper` 调用的是**同一套完整的 `aces::ACES` 十步管线**，唯一差别只是传入的亮度增益倍数不同：

- `ACESToneMapper`：`aces::ACES(color, 1.0f)`
- `ACESLegacyToneMapper`：`aces::ACES(color, 1.0f / 0.6f)`（亮度增益约 `1.667`）

也就是说，Filament 两条 ACES 路线都享受完整色域转换与护色处理。这套完整流程（`ToneMapper.cpp` 核对源码）输入输出均为线性 Rec.2020 广色域（`ash_renderer` 内部渲染使用线性 sRGB，所以在进出十步流程前后各多做一次 sRGB ↔ Rec.2020 矩阵转换），具体十步及全部常量如下：

1. **转换到 ACES 工作色域 AP0**：`ap0 = Rec2020_to_AP0 * color`。
2. **低亮度光晕增强（Glow 模块）**：依次调用 `rgb_2_saturation`、`rgb_2_yc`（其中 `ycRadiusWeight = 1.75`）、`sigmoid_shaper` 和 `glow_fwd`，常量取 `RRT_GLOW_GAIN = 0.05`、`RRT_GLOW_MID = 0.08`。它会根据像素的饱和度给暗部和低强度彩色补一点柔和提亮，避免暗处发死。
3. **红色相保护修正**：通过 `rgb_2_hue` 和 `center_hue` 定位红色附近的色相，配合常量 `RRT_RED_SCALE = 0.82`、`RRT_RED_PIVOT = 0.03`、`RRT_RED_HUE = 0`、`RRT_RED_WIDTH = 135`，防止高饱和红色在压缩时变脏或发橙。
4. **切到渲染工作色域 AP1 并钳制上界**：把 `AP0` 乘矩阵转到 `AP1`，并钳制在半精度浮点上界以内。
5. **第一级受控去饱和**：用 AP1 亮度权重求灰度 `luma`，按 `ap1 = mix(luma, ap1, RRT_SAT_FACTOR)` 做轻微收拢，其中 `RRT_SAT_FACTOR = 0.96`。
6. **亮度增益位**：`ap1 *= brightness`（`ACES` 取 `1.0`，`ACES_LEGACY` 取 `1.667`）。在 `ash_renderer` 中，面板和远程控制里的色调映射亮度增益旋钮直接挂在这一步。
7. **Hill RRT+ODT 有理函数拟合**：这一步完成真正的胶片感亮度压缩（出处为 colour-unity 的 CIECAM02 推导），形状和 Narkowicz 一样，但五个系数拟合的是完整的 RRT+ODT 流程：

$$
g(x) = \frac{x(ax + b)}{x(cx + d) + e}
$$

   其中常量为 `a = 2.785085`、`b = 0.107772`、`c = 2.936045`、`d = 0.887122`、`e = 0.806889`。
8. **暗环境观看补偿（Dim Surround）**：调用 `darkSurround_to_dimSurround`，经过 `AP1 → XYZ → xyY` 对亮度 `Y` 做 `DIM_SURROUND_GAMMA = 0.9811` 的幂次校正后再转回 `AP1`，适配普通室内环境观看显示器时的对比度感知。
9. **第二级受控去饱和**：`mix(luma, linearCV, ODT_SAT_FACTOR)`，其中 `ODT_SAT_FACTOR = 0.93`。
10. **转回输出色域 Rec.2020**：`AP1_to_Rec2020 * linearCV`（在 `ash_renderer` 里最后再转回线性 sRGB）。

与裸 Narkowicz 相比，这套流程把色相漂移和高光褪色都控制在了广色域工作空间里，高光过渡到白色的过程更平滑自然，不会把中亮度的暖墙、红布提前洗成灰白。

## 亮度与色度分离：EVILS 缩放（可选层）

如果希望高饱和颜色哪怕到了极高亮度也严格保持色度比例不变，Filament 还提供了第二层可选机制——Troy Sobotka 2021 年提出的 **EVILS**（Exposure Value Invariant Luminance Scaling，曝光无关亮度缩放，位于 `filament/src/details/ColorGrading.cpp`）：

1. 先算输入颜色的标量亮度 `luminanceIn = dot(x, w)`；
2. 只对这个标量亮度套用色调映射曲线，得到目标亮度 `luminanceOut = toneMapper(luminanceIn)`；
3. 计算色度比例 `chromaRatio = x / peak`，并按剩余余量 `maxReserves = 1 - chromaRatio` 把亮度增量按比例分摊回三个通道。

这样处理后，**曲线只压缩亮度，三通道的色度比例几乎不动**。在 Filament 查看器中，这个开关叫 `luminanceScaling`，默认关闭；同类的还有色域外回拉保护 `gamutMapping_sRGB`。目前 `ash_renderer` 尚未引入这一层，留作后续如有高饱和色保色需求时的备选方案。

## Color Grading 3D LUT 管线（第三层）

Filament 把整条后期调色（Color Grading）流程预烘焙进一张 `32³` 的三维纹理查找表（3D LUT）里，运行时每个像素只需要做一次三维纹理采样就能跑完所有调色步骤。表里每一格颜色按以下顺序依次经过各个环节（见 `ColorGrading.cpp`）：

1. 夜视适应（`scotopicAdaptation`，Cao et al.）
2. 白平衡（CIECAT16 von Kries 适应）
3. 通道混合（Channel Mixer）
4. 阴影 / 中间调 / 高光分区调色（Tonal Ranges）
5. 转入对数空间 **LogC** → **ASC CDL**（电影工业标准坡度/偏移/幂次调色）→ **对比度**（DaVinci Resolve 同款公式，中灰锚点取 `MIDDLE_GRAY_ACEScct`）→ 转回线性空间
6. 自然饱和度（Vibrance，优先提低饱和区域）→ 全局饱和度（Saturation）→ RGB 曲线
7. **色调映射**（可包含 EVILS 分支）
8. 输出色彩空间变换 → 色域映射（Gamut Mapping）→ 钳制到 `[0, 1]`（`saturate`）→ **OETF（光电转换函数，即 sRGB 编码）** → 自定义 LUT

这条流水线有两个很值得学习的纪律：**钳制范围和 sRGB 编码永远只在最后一步做一次**；另外，烘焙成 3D LUT 主要是为了省算力，在桌面端全屏后处理里直接算矩阵和调色函数成本同样可以接受。`ash_renderer` 目前在 `ash_renderer/shaders/common/color_grading.wgsl` 与 `ash_renderer/shaders/post/present_tonemap.wgsl` 中采用的是实时全屏计算的方式（未做 3D LUT 烘焙），sRGB 编码则交给交换链的 `SRGB` 视图硬件在最终写屏时执行恰好一次。

## 曝光口径为什么必须跟着曲线一起校准

曝光标定和曲线选型其实是**两个独立的旋钮**，但曝光锚点必须跟着曲线的线性区间重新标定：

- **Filament 的做法**：查看器默认把手动曝光偏移设在 `0.0` EV（曝光值，每增加 1 EV 亮度翻倍，以 $2^{\text{EV}}$ 乘在调色链最前端），它不靠拉高曝光去硬救曲线，而是靠真实的物理光度单位（方向光 lux + IBL 环境光）让场景落在合理亮度里；调对比度时则以 ACEScct 域的中灰 `MIDDLE_GRAY_ACEScct` 为不动点，而不是直接照搬线性域的 `0.18`。
- **`ash_renderer` 的三次曝光标定演变**：
  - 早期预曝光阶段（8.2.4）：`6.3e-4`；
  - 适配 Narkowicz 肩部阶段（8.4.1）：`0.00032`（20000 lx 满日照下，白墙亮度约 `1.7` HDR，深入肩部，斜率仅约 `0.12`，正是画面大面积发灰的主要原因）；
  - 适配完整版 ACES 线性段阶段（8.6.3 至今，定义于 `ash_renderer/shaders/common/brdf.wgsl`）：**`EXPOSURE = 0.00016`**。在这个锚点下，直射中灰面约 `0.25` HDR，白墙约 `0.85` HDR，正好落在完整 ACES 曲线的线性段上沿，把高光肩部真正留给太阳高光和自发光体。

每一个曝光锚点都只对当时那条色调映射曲线成立；只要换了曲线，双渲染器对比就必须同步重标曝光，否则画面亮度和饱和度根本没法横向比较。

## Khronos PBR Neutral 的特点与取舍

Khronos 推出的 `PBR_NEUTRAL`（同样收录在 `ToneMapper.cpp`）针对的是电商和产品展示场景，设计目标非常直白：“高饱和产品颜色绝不能被压灰或偏色”。它的行为规则很简洁：

- 亮度在 `0.8` 以下时完全不做改动（保持 1:1 直出）；
- 高光段从 `startCompression = 0.8 - 0.04 = 0.76` 开始按峰值平滑压缩到 `1.0`，只配非常克制的去饱和度 `desaturation = 0.15`，色相全程不漂移。

项目在 8.6 阶段没有选择把它作为默认曲线，原因是当前管线以对齐 Filament 的电影感成像链路为目标，而且“完整版 ACES + 重校曝光到 `0.00016`”已经解决了受光面发灰的问题。如果以后碰到极高饱和商品展示类场景对 ACES 褪色仍不满意，补上 `PBR_NEUTRAL` 只需要约 10 行 WGSL，随时可以挂到现有的 `BloomParams.curve` 开关里做对比。

## 画面发灰的三层原因与对照现状

回过头看最初 Sponza 画面发灰的问题，三个原因按影响大小排列如下：

1. **曝光锚点偏高**（主因）：把普通漫反射受光面送进了曲线肩部，导致三通道一起被压向白色。
2. **裸 Narkowicz 曲线的逐通道压缩**（次因）：缺少工作色域转换、红修正与受控去饱和，高光色相偏移明显。
3. **暗部只有中性灰常量环境光**（暗部原因）：当时还没有彩色天空与全局光照，阴影面只剩 800 lx 的灰色常量 ambient，本身就没有色相。

下表汇总了 Filament、`ash_renderer` 改造前与现行实现各层的对照关系：

| 层级 | Filament | `ash_renderer`（8.6 改造前） | `ash_renderer`（现行状态） |
|---|---|---|---|
| 色调映射曲线 | 完整版 ACES（AP0/AP1 + Glow + 红修正 + Hill 拟合 + 暗包围补偿），LEGACY 仅多 `1.667` 增益 | 裸 Narkowicz 逐通道拟合（Rec.709） | 已换成完整版十步 ACES（`present_tonemap.wgsl`），`curve = 0` 保留 Narkowicz 作对照，增益位外露 |
| 曝光标定 | EV 旋钮 + 光度单位 + ACEScct 中灰锚点 | 固定常量 `0.00032`，白墙落在 `1.7` HDR 肩部 | 基础锚点已重校为 `0.00016`（`common/brdf.wgsl`），后续又增加了自动曝光 `post/exposure.wgsl` 与 EV 偏移 |
| 亮度/色度分离 | 可选 EVILS + 色域映射（默认关） | 无 | 未引入，按需保留 |
| 后期调色 | 全链预烘焙进 `32³` 3D LUT | 无 | 后续已补齐显示域实时调色（`common/color_grading.wgsl`）与颜色校验直方图（`post/color_scope.wgsl`），未做 3D LUT 烘焙 |
| 间接光 | 彩色 IBL 环境光 | 800 lx 灰色常量 ambient | 步骤 9 已落地天空 IBL 与 SCGI，消除暗部纯灰 |
| sRGB 编码 | 调色链末尾执行一次 OETF | 交换链 `SRGB` 视图硬件编码一次 | 维持不变，全程线性计算、写屏时硬件编码一次 |

## 使用 Filament `gltf_viewer` 做对比截图的注意事项

以后需要重新拿 Filament 官方的 `gltf_viewer` 跟 `ash_renderer` 同机位对比时，以下四个坑直接避开：

- **参数格式与单位**：`shutterSpeed` 的单位是 **1/秒**（如果误填成 `0.1935`，实际快门变成 `5.17` 秒，画面会彻底过曝白屏）；`toneMapping` 挂在 `view.colorGrading` 下，且必须写**字符串字面量**（如 `"LINEAR"`，不能写数字 `0`）；光源 `type` 必须大写（如 `"SUN"`）。
- **关闭默认 IBL 才能单独测试太阳**：当 `--ibl` 为空时，查看器会自动加载内置的 `assets/ibl/lightroom_14b`；而且只要加载了有效 IBL，查看器就会拿 IBL 估算出的主方向覆盖设置里的太阳光，导致均匀环境下太阳几乎消失。想单独对比太阳直射，必须给 `--ibl` 传一个无效路径把它压掉。
- **异步加载必须配合足够的帧数再截图**：使用 `--screenshot` 时必须带上 `--frames`，glTF 资产是异步加载的，只跑 40 帧往往截到空场景，设到 `300`～`600` 帧才稳妥。
- **Sponza 同机位参考配方**：加 `-s` 保留实际尺寸（Sponza 根节点自带 `0.008` 缩放，正好与引擎米制一致）；配置 `camera.enabled = true`、`center`/`lookAt` 与焦距 `focalLength = 28.97`（约对应垂直视场角 45°）；曝光取光圈 `aperture = 16`、感光度 `ISO = 100`、快门倒数 `shutterSpeed = 20.345`（折算曝光系数正好约等于 `0.00016`）；最后加上 `--window-size 1600x900 --frames 600 --screenshot` 即可导出干净的无 UI 对比图。

## 来源与涉及源码

- 参考源码：本地 Filament 检出 `F:\okzkx\filament`（commit `373190d49`，`rc/1.78.1-cut` 开发线），主要参考 `filament/src/ToneMapper.cpp`、`filament/src/details/ColorGrading.cpp`、`libs/viewer/include/viewer/Settings.h` 与 `libs/viewer/src/Settings.cpp`。
- `ash_renderer` 现行实现：
  - 完整版 ACES 十步流程与 Narkowicz 对照：`ash_renderer/shaders/post/present_tonemap.wgsl`
  - 曲线输入公共表达式与 `BloomParams`：`ash_renderer/shaders/common/tonemap_shared.wgsl`
  - 基础曝光锚点 `EXPOSURE = 0.00016`：`ash_renderer/shaders/common/brdf.wgsl`
  - 显示域调色与自动曝光：`ash_renderer/shaders/common/color_grading.wgsl`、`ash_renderer/shaders/post/exposure.wgsl`、`ash_renderer/src/render/passes/post/`
- 相关阅读：[Filament BRDF 参考](Filament%20BRDF参考.md)
