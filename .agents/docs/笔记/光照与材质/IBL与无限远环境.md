# IBL：无限远环境光照的表示与边界

要在渲染器里给物体加上“从四面八方照过来的环境光”，有三件事最容易混成一团：IBL（Image-Based Lighting，基于图像的光照，也就是把一张环境图当成四面八方的光源来照亮物体）到底指什么、不同的数据格式能表达哪些环境，以及它和全局光照（GI）的边界在哪里。

**核心判断很简单：判断一种做法算不算 IBL，看的是光的来源是不是一张环境图，而不是这张图后来被压缩成了什么数据格式；与此同时，“无限远环境”天然没有遮挡、没有空间位置变化、也没有多次弹射，所以 IBL 只是环境光照的基线，不是全局光照的终点。**

读完这篇，你可以清楚地区分哪些环境光方案属于 IBL、为什么球谐系数和方向桶各有取舍，以及在 `ash_renderer` 里天空、IBL、表面缓存全局光照（SCGI）和光线追踪是怎么分工的。

## IBL 的判据在光源来源，不在存储形状

![物理天空到环境光 (IBL) 烘焙分流链](../_assets/sky-ibl-pipeline.png)

IBL 不是某一种固定的贴图或数据结构，而是一类思路：先把周围的环境光照拍成一张图，再用这张图去积分计算物体表面收到的入射光。

这张环境图可以原样存成立方体贴图（cubemap，用 6 张正方形贴图拼成一个包围盒）、经纬展开图（equirectangular map）、八面体贴图或半球图；也可以在预处理阶段把图像投影压缩成一组数学系数再存起来。只要源头是环境图，压缩后的存储格式并不改变它属于 IBL 的本质。

| 表示方式 | 能表达什么样的环境光 | 属于环境图驱动（IBL）吗 |
|---|---|---|
| 常量 ambient（一个固定颜色） | 四面八方完全一样的光 | 属于均匀环境图的退化形式 |
| 半球 / 双色 ambient（天色 + 地色） | 只能区分大致的上下冷暖 | 不属于，只是解析插值近似 |
| 解析天空模型（如物理大气散射） | 只限于大气公式本身能算出的天空 | 不属于，它是实时解析求值 |
| SH 系数（球谐，如 L1 / L2 / L4） | 低频、平滑变化的方向分布 | 通常是环境图投影压缩的产物 |
| SG、HL2、小波等其他球面基函数 | 比球谐稍微局部一点的方向分布 | 通常是环境图压缩的产物 |
| 立方体贴图 / 经纬图 / 八面体图 / 半球图 | 任意复杂环境（太阳、窗户、室内外 HDR 照片） | 是，最通用的原始载体 |

因此，无论是“逐像素直接采 cubemap”、“预滤波 cubemap 加 DFG 查找表”，还是“投影成 SH-L2（二阶球谐）”或“投影成 GlobalProbe 16 个方向桶”，本质上都是 **IBL 的不同编码方式**，差别只在精度、显存与计算成本。`ash_renderer` 里 9.2 段的 SH-L2 和 9.3 段的 GlobalProbe 16 桶，是从同一张天空 cubemap 投影出来的两种编码，并不是互相替代的两代技术。

甚至连早期最简陋的常量环境光，本质上也是 IBL 退化到 0 阶的特例。如果四面八方传来的环境辐亮度处处相等，都是常量 $L$，那么朝向任意法线 $\mathbf{n}$ 的表面收到的半球辐照度（irradiance，表面单位面积收到的总入射光）就是：

$$
E(\mathbf{n}) = \pi L
$$

再乘上 Lambert 漫反射系数 $\frac{\text{diffuseColor}}{\pi}$，两个 $\pi$ 恰好抵消：

$$
L_o = \frac{\text{diffuseColor}}{\pi} \cdot E(\mathbf{n}) = \text{diffuseColor} \cdot L
$$

所以 `ash_renderer` 在关闭 IBL 时回退的 `albedo * ambient_color`（见 `ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl` 与 `ash_renderer/shaders/scene/transparent/transparent_forward.wgsl`），等价于“每个方向亮度完全相同的常量环境图”——只不过它缺少高光项，而且直接乘的是 `albedo` 而不是扣掉金属度后的 `diffuseColor`。

## 只有图像能承载任意环境，系数基是有损压缩

上面那张表里，真正的分界线是**能不能表达任意形状的光照环境**：

- **图像参数化（cubemap、经纬图、八面体图）**：只要分辨率和浮点精度足够，什么环境都能原样存下来，不管是极小极亮的太阳圆盘，还是室内高对比度的亮窗。它是唯一通用的无损表示（受限于像素分辨率与位深）。
- **SH / SG 等系数基**：本质是对环境图做低频有损压缩。比如 SH-L2 每个颜色通道只有 9 个系数，能很好地保留大尺度的天蓝地暖过渡，但太阳或小窗户这类尖锐亮点会被糊成一片柔和光斑。提高阶数会增加计算和存储成本，依然不擅长表达锐利高频细节。
- **解析天空模型**：只能算公式里写死的物理大气。如果场景换成了室内摄影棚、夜晚霓虹街区，或者头顶多了一栋遮光建筑，解析公式就无能为力了。
- **半球图**：只记录上半球的光照。算漫反射需要对整个法线半球积分，遇到朝侧或朝下的表面时，下半球的光要么硬塞一个固定地面色，要么直接当成 0；用完整的 cubemap 就没有这个假设。

`ash_renderer` 的开发顺序正好体现了这条分界：9.1 段的物理天空是**解析模型**，直接拿来画背景像素没问题，但如果每个受光像素都去用解析公式积分整个半球来算漫反射，代价太高；于是 9.2 段先把解析天空**捕获成一张环境 cubemap**，让图像成为统一数据源，再从这张图投影出 SH-L2、GlobalProbe 16 桶和高光预滤波 mip 链。捕获这一步并不是“换了一套天空”，而是把昂贵的解析公式转换成方便着色器查表和压缩的通用图像。

## 无限远环境缺遮挡、缺位置、缺多跳，所以它不是 GI

把环境光抽象成“一张包裹在无限远处的环境图”，就等于默认接受了三个无法回避的物理假设：

| 缺少什么 | 画面上会出现什么穿帮 | 需要谁来补齐 |
|---|---|---|
| **遮挡（Visibility）** | 封闭房间的天花板和墙角照样被室外天空照亮（漏光） | 光线追踪、阴影、带可见性的光照缓存 |
| **空间位置变化（Position）** | 走廊亮处和暗处、室内和室外拿到完全一样的天空光 | 光照探针网格、世界空间缓存 |
| **多次弹射（Multi-Bounce）** | 阳光照在红墙上，旁边的白墙却不会染上柔和的红色色渗 | 支持自查询的光照缓存、路径追踪 |

这三个缺陷都不是“编码精度不够”造成的。就算把 SH-L2 升级到更高阶，或者把 cubemap 放大到 `4096²`，室内漏光依旧存在，不同位置的环境光依然一模一样，墙面之间也不会产生互相染色的多跳反弹。

因此，**IBL 是全局环境基线，不是全局光照的完整形态**。在 `ash_renderer` 里，这两者明确分成两层：9.2～9.3 段的 IBL 覆盖全部受光材质（包括不透明和半透明），9.7 段的 SCGI（Surface Cache Global Illumination，表面缓存全局光照）则在不透明像素且处于 GI 作用范围盒（Volume）内时，用世界空间缓存替换掉 IBL 的漫反射项（并在需要时利用缓存可见度压暗背阴高光）。两层的融合公式与回退逻辑详见 [SCGI 间接光注入端](SCGI间接光注入端.md)，四类主流 GI 路线的横向对比见 [全局光照谱系调研](全局光照谱系调研.md)。

## SH-L2 与 GlobalProbe 16 桶是同一层的两种编码

很多时候容易误以为“9.3 的 GlobalProbe 取代了 9.2 的 IBL”，其实两者的关系非常清晰：

- **同源并行，互不依赖**：两者都是直接从同一张天空源 cubemap 投影算出来的，并不是先算 SH-L2 再转成 16 桶。
- **重烘时同步生成，开销极小**：每当天空参数变化触发重烘时，两者会一起更新。SH-L2 占 9 个 `vec4`（144 B），GlobalProbe 16 桶占 `16 × 64 B = 1 KB`，相比捕获天空图和生成预滤波链几乎可以忽略不计。
- **着色时按 `ibl_mode` 二选一**：`ibl_mode = 0`（默认）用 SH-L2 计算漫反射辐照度，`ibl_mode = 1` 按法线选中 16 个方向桶之一并求值 $\mathbf{l}_0 + \mathbf{l}_1 \cdot \mathbf{n}$。切换模式不需要重新烘焙。
- **高光通道完全不受影响**：镜面间接光始终走 split-sum（拆分求和近似）：读取按粗糙度逐级模糊好的预滤波 cubemap（mip 链，由粗糙度决定采样层级）再乘以 DFG LUT（一张预先把微表面 BRDF 菲涅尔积分算好的二维查找表）。无论漫反射选 L2 还是 16 桶，高光路径完全一样。

选择 SH-L2 还是 16 桶，本质是在**平滑度**与**数据格式统一**之间权衡：SH-L2 在整个球面上连续平滑、没有接缝；16 桶是分段查找表，在桶边界处会有硬切换，但它的每个桶都存着与 SCGI 表面缓存 patch（贴在场景表面上的局部光照记录）完全同结构的 `RGBL1` 系数，方便远场回退时共用一套求值与格式。详细数学对照见 [SH 与光照探针](SH与光照探针.md)。

## 光线追踪是计算工具，不是和 IBL 并列的表示格式

讨论“除了 IBL 还有什么间接光方案”时，最好把两个维度拆开看：

- **光照数据存在哪里**：存在贴图里（烘焙光照图）、存在空间采样点上（探针）、存在当帧屏幕缓冲里（SSGI，屏幕空间全局光照），或者存在世界空间的加速数据结构里（表面缓存 / 体素缓存）。
- **光照数值怎么算出来**：解析公式、预积分查表、硬件光线追踪，或者逐帧更新缓存。

光线追踪属于第二个维度——它是**求解手段**，可以用来算阴影、镜面反射、环境光遮蔽，也可以用来算漫反射间接光。大家常说“光追更适合做镜面反射”，根源在于采样方差带来的成本差距：

- **镜面反射是窄锥采样**：光滑表面的反射方向非常集中，每个像素打 1 条射线就能得到噪点很低的结果。
- **漫反射是整个半球的余弦加权积分**：四面八方都有贡献，单条射线的随机误差极大，直接逐像素追踪往往要打几十上百条射线再配合强降噪才能收敛；叠加多次弹射后开销更高。

所以实时渲染中常见的工程路线，并不是直接逐像素暴力追踪漫反射，而是**用射线去更新世界空间缓存或探针，屏幕着色时再廉价查询缓存**——这样射线预算花在有限的缓存条目上，不会随着屏幕分辨率翻倍而失控。`ash_renderer` 的 SCGI 正是这条思路：9.4 段搭建硬件光线求交基建（Vulkan `ray query`），9.6 段用射线更新表面 patch，9.7 段在屏幕侧以四分之一分辨率查表、滤波并双边上采样回全屏。

顺带澄清一个常见误解：**SSAO（屏幕空间环境光遮蔽）只负责压暗缝隙，不传递颜色**。它是基于屏幕深度的局部遮蔽近似，不是全局光照；把它乘在 IBL 上能让墙角更有立体感，但不会变出彩色反弹光。

## 在 ash_renderer 中的现行落点与显存开销

步骤 9 的四层环境与间接光能力目前已在 `ash_renderer` 中全部落地：

| 阶段 | 环境光来源 | 是否属于 IBL | 现行源码位置 |
|---|---|---|---|
| 9.1 物理天空 | 实时解析大气散射（渲染背景像素） | 否，解析模型 | `ash_renderer/shaders/common/sky.wgsl` |
| 9.2 天空盒 IBL | 天空捕获成 cubemap → SH-L2 漫反射 + 预滤波高光 + DFG LUT | 是，IBL 主体 | `ash_renderer/shaders/common/ibl.wgsl`、`ash_renderer/shaders/scene/ibl/`、`ash_renderer/src/render/passes/ibl/` |
| 9.3 GlobalProbe | 同一张天空 cubemap 投影成 16 个方向桶（`RGBL1`） | 是，另一种漫反射编码 | `ash_renderer/shaders/common/octahedral.wgsl`、`ash_renderer/shaders/scene/ibl/global_probe.wgsl` |
| 9.7 SCGI | Volume 内不透明像素改用世界空间表面缓存替换漫反射 | 否，属于世界空间 GI | `ash_renderer/src/render/passes/gi/`、`ash_renderer/shaders/scene/gi/` |

三层开关的依赖与回退关系如下（对应 `ash_renderer/src/render/passes/ibl/config/settings.rs`、`ash_renderer/src/driver/render_loop/prepare/ibl.rs` 与 `ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`）：

- **天空是 IBL 的上游**：当 `sky_enabled = false` 时，背景退回清屏色，同时驱动端也会把传给 GPU 的 `ibl_enabled` 置 0，整条环境光链路自动回退到步骤 8 的常量 `albedo * ambient_color`（此时不会触发捕获或烘焙）。
- **关闭 IBL（`ibl_enabled = false`）**：跳过环境烘焙，所有受光材质退回常量 `albedo * ambient_color`。
- **关闭 SCGI（`gi_enabled = false` 或关闭注入）**：不透明像素平滑回退到 IBL 基线。
- **按需重烘**：每帧可见天空背景都实时解析求值；环境 cubemap、SH-L2、预滤波链和 16 桶只在太阳方向、天空参数或相机海拔等输入发生变化时才触发重烘，平时零烘焙开销。

具体显存占用也很轻巧（参数来自 `ash_renderer/src/render/passes/ibl/resources/targets.rs`）：

- **环境 cubemap（含全套 9 级 mip，RGBA16F）**：`mip 0` 为 `256² × 6` 约 `3 MiB`，作为源天空图；`mip 1..8` 共约 `1 MiB`，存各级粗糙度的预滤波高光，整张图合计约 `4 MiB`。
- **DFG LUT（`128²`，共用 `RGBA16F` 格式）**：约 `128 KiB`（共用同一种硬件格式，启动时只需一次格式能力检查）。
- **SH-L2 系数缓冲**：9 个 `vec4f`，共 `144 B`。
- **GlobalProbe 16 桶缓冲**：16 桶 × 4 个 `vec4f`，共 `1 KB`。

## 来源与相关阅读

- 物理天空解析求值：`ash_renderer/shaders/common/sky.wgsl`（`sky_radiance(dir, include_sun)`；捕获环境图时传 `include_sun = false` 排除太阳圆盘，避免和直接光重复计算）
- IBL 核心函数与烘焙着色器：`ash_renderer/shaders/common/ibl.wgsl`、`ash_renderer/shaders/scene/ibl/`（`sky_capture.wgsl`、`sh_project.wgsl`、`sh_reduce.wgsl`、`prefilter.wgsl`、`brdf_lut.wgsl`、`global_probe.wgsl`）
- IBL 宿主资源与配置：`ash_renderer/src/render/passes/ibl/resources/targets.rs`、`ash_renderer/src/render/passes/ibl/config/settings.rs`、`ash_renderer/src/driver/render_loop/prepare/ibl.rs`
- 帧 UBO（352 B，包含 `sky_enabled`、`ibl_enabled`、`ibl_mode`、`ibl_intensity` 与 `scgi` 字段）：`ash_renderer/shaders/common/frame.wgsl`、`ash_renderer/src/render/resident/tables/frame_uniforms.rs`
- 常量环境光回退点：`ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl` 与 `ash_renderer/shaders/scene/transparent/transparent_forward.wgsl`
- 工程施工计划：[9.2 天空盒 IBL 施工计划](../../开发步骤/9-表面缓存全局光照/9.2-天空盒IBL/施工计划：天空盒IBL.md)、[9.3 GlobalProbe 方向桶施工计划](../../开发步骤/9-表面缓存全局光照/9.3-GlobalProbe方向桶/施工计划：GlobalProbe方向桶.md)
- 相关笔记：[SCGI 间接光注入端](SCGI间接光注入端.md)（IBL 与 SCGI 的注入公式与分层）、[SH 与光照探针](SH与光照探针.md)（L2 与 16 桶的数学与工程对比）、[全局光照谱系调研](全局光照谱系调研.md)（四类 GI 路线与选型阶梯）、[Filament BRDF 参考](Filament%20BRDF参考.md) 与 [Unity PBR 调研](Unity%20PBR%20调研.md)（split-sum 与高光预滤波细节）
