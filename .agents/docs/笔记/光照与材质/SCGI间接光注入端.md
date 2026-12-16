# SCGI 的间接光注入端：谁的环境光被替换

天空盒 IBL（基于图像的环境光照）落地之后，场景里的环境光不再是一个单调的固定颜色；但再往上叠加 SCGI（Surface Cache Global Illumination，表面缓存全局光照）时，并不是把所有材质的环境光都一股脑换成表面缓存。很多初学者在排查透明玻璃颜色异常、或者奇怪为什么场景远处和近处间接光表现不同时，根源往往出在没分清两层环境光各自管哪一块。

**整个间接光注入端分两层工作：IBL 是所有受光材质（包括不透明与半透明）的环境光基线；SCGI 只在此基础上替换“不透明像素、且位于 GI 作用范围盒（Volume）内部”的漫反射间接光（并可选叠加间接高光遮蔽来压暗背阴泛灰），透明物体、背景和调试视图都不经过 SCGI；任何一层关掉都能干净回退到上一层。**

本文把这两层环境光的替换范围、注入公式、实际着色器细节和开关回退关系讲清楚。世界空间表面缓存的内部结构见 [Unity SCGI 实现](Unity%20SCGI%20实现.md)，IBL 本身的表示与边界见 [IBL 与无限远环境](IBL与无限远环境.md)。

## 两层环境光的分工与回退链路

先把管线里与环境相关的三层放到同一张表里看清各自的职责：

| 层级 | 数据来源 | 作用范围 | 控制开关 | 关掉后回退到什么 |
|---|---|---|---|---|
| **可见天空（9.1）** | 解析物理天空 `sky_radiance(dir)` | 深度为远平面的背景像素 | `sky_enabled` | 清屏背景色（`CLEAR_COLOR`） |
| **天空盒 IBL（9.2 / 9.3）** | 天空 cubemap → SH-L2 或 GlobalProbe 16 桶（漫反射）+ 预滤波 cubemap / DFG LUT（高光） | **全部受光材质**：不透明物体 + 半透明物体 | `ibl_enabled`（且要求 `sky_enabled` 开启） | 步骤 8 的常量环境光 `albedo * ambient_color` |
| **表面缓存 SCGI（9.7）** | 世界空间 Volume / cell / patch 缓存查表后上采样的 `E(P, N)` | **仅不透明像素、且在 Volume 覆盖范围内** | `gi_enabled` 与注入开关 `scgi` | 平滑回退到 IBL 基线 |

关于这三层开关，有三条实际规则要记牢：

- **天空是 IBL 的上游数据源**：在现行驱动代码（`ash_renderer/src/driver/render_loop/prepare/ibl.rs` 与 `ash_renderer/src/render/passes/ibl/config/settings.rs`）中，IBL 环境图是从程序化天空捕获来的，所以一旦关闭 `sky_enabled`，传给 GPU 的 `ibl_enabled` 也会被自动置 `0`，环境光统一退回常量 `ambient`；如果想保留天空背景但单独对比无 IBL 的效果，只需保持 `sky_enabled = true` 并关闭 `ibl_enabled`。
- **半透明物体接 IBL，不接 SCGI**：透明层走前向渲染（`transparent_forward.wgsl`），既不写 G-buffer（延迟渲染的几何缓冲），也没有参与屏幕空间的四分之一分辨率 SCGI 查表与双边上采样，因此透明物体只使用 IBL 基线。
- **逐层可回退是验收硬要求**：关掉 SCGI 必须严格退回纯 IBL，关掉 IBL 必须严格退回步骤 8 的常量环境光，确保每一层的画面贡献和耗时都能独立 A/B 对比。

## 两层的注入公式与着色器细节

### 第一层：IBL 注入（不透明与透明共用）

不透明合成着色器（`gbuffer_composite.wgsl`）与透明前向着色器（`transparent_forward.wgsl`）共同调用 `ash_renderer/shaders/common/ibl.wgsl` 里的 `ibl_compose_terms`，套用完全相同的漫反射与 split-sum（拆分求和近似）高光公式：

$$
\text{ibl\_diffuse} = \text{diffuseColor} \cdot \frac{1}{\pi} \cdot E(\mathbf{n}) \cdot \text{ibl\_intensity}
$$

$$
\text{ibl\_specular} = \text{prefiltered}\!\left(\mathbf{R},\ p_{\text{ibl}}\right) \cdot \left(F_0 \cdot \text{dfg}.x + \text{dfg}.y\right) \cdot \text{ibl\_intensity}
$$

$$
\text{shaded} = \text{light\_sum} + \text{ibl\_diffuse} + \text{ibl\_specular}
$$

拆开看公式里每一项的含义：

- **辐照度 $E(\mathbf{n})$**：默认来自天空 SH-L2（二阶球谐，9 个系数，投影时已折入余弦卷积系数）；当 `ibl_mode = 1` 时，改为按法线选中 GlobalProbe 16 个方向桶之一求值 $\mathbf{l}_0 + \mathbf{l}_1 \cdot \mathbf{n}$。再乘上 Lambert 漫反射因子 `Fd_Lambert() = 1 / π`，与直接光漫反射保持完全统一的能量单位。
- **金属不参与漫反射间接光**：因为 $\text{diffuseColor} = \text{albedo} \cdot (1 - \text{metallic})$，纯金属（`metallic = 1`）的 `ibl_diffuse` 自然归零，只保留高光反射。
- **高光项与抗闪烁处理**：反射方向 $\mathbf{R} = \text{reflect}(-\mathbf{V}, \mathbf{n})$，查预滤波 cubemap 时按感知粗糙度 $p_{\text{ibl}}$ 选择 mip 层级，再乘 `128²` DFG 查找表给出的 `(A, B)` 系数。进入查表前还会经 `ibl_normal`（把双面叶片/帘布背面的法线翻回视线侧）和 `ibl_roughness`（用屏幕法线导数方差撑开高光粗糙度，即 Toksvig 屏幕空间高光抗锯齿）两步防噪处理，消除法线贴图高频细节产生的白点闪烁。
- **太阳圆盘不重复计入**：捕获天空 cubemap 时会排除太阳圆盘本身（`include_sun = false`），太阳的直射漫反射与高光完全交由直接光 `surfaceShading` 负责，避免双倍能量。
- **统一曝光**：IBL 与直接光都处于未乘曝光的物理光照域，最后在合成末尾一起乘上曝光常量 `EXPOSURE`（自发光项不乘曝光，直接叠加进 HDR 供后续泛光使用）。

### 第二层：SCGI 替换（只替换 Volume 内的不透明漫反射）

当 SCGI 开启时，不透明延迟合成着色器（`gbuffer_composite.wgsl` 的 `apply_scgi`）会读取经过全分辨率双边上采样后的贴图 `scgi_irradiance`：它的 RGB 存着预缩放后的表面缓存辐照度（写入时乘了 `GI_PRE_EXPOSURE = 0.01` 防止半精度浮点溢出，读取时乘回 `100.0` 还原为 $E_{\text{cache}}(P, \mathbf{n})$），Alpha 通道存着缓存覆盖率 $\text{cov} \in [0, 1]$。

替换逻辑如下：

$$
E_{\text{cache}} = \text{irr.rgb} \times 100.0, \qquad \text{micro\_ao} = \text{mix}\!\left(1.0,\ \min(\text{occlusion},\ \text{ssao}),\ 0.35\right)
$$

$$
\text{indirect} = \text{diffuseColor} \cdot \frac{1}{\pi} \cdot \left(E_{\text{cache}} \cdot \text{gi\_intensity}\right) \cdot \text{micro\_ao}
$$

$$
\text{scgi\_diffuse} = \text{mix}\!\left(\text{ibl\_diffuse} \cdot \text{ssao},\ \text{indirect},\ \text{cov}\right)
$$

这里有三个贴合工程现实的细节：

1. **边界平滑回退**：像素在 Volume 内部且查到有效表面缓存时，$\text{cov} \to 1$，漫反射完全由 SCGI 接管；超出 Volume 范围或尚未分配到 patch 时，$\text{cov} \to 0$，平滑过渡回 `ibl_diffuse * ssao`（其中 IBL 可按设置采用 SH-L2 或 GlobalProbe 16 桶），不会在体积边界切出一条硬边。
2. **微尺度遮蔽保留**：世界空间表面缓存的体素最细边长通常在半米量级，管不住几厘米的墙缝和家具接触阴影，因此在 `indirect` 上保留了 35% 权重的局部微遮蔽（取材质 AO 与 SSAO 的较小值），而纯 IBL 回退路径仍乘完整的屏幕空间 `ssao`。
3. **可选的间接高光遮蔽（Lagarde Specular Occlusion）**：SCGI 本身只计算漫反射间接光，不生成镜面反射（局部镜面反射由后续的 SSR 等反射管线处理）。但如果室内或浓密树荫下漫反射已经很暗，高光项却仍毫无遮挡地读着室外亮蓝的天空预滤波图，阴影里的粗糙地面和墙壁就会泛出一层诡异的灰白反光。为此，`apply_scgi` 加入了可选的间接高光遮蔽（受 `GiSettings::specular_occlusion` 与强度 `so_strength` 控制）：用 SCGI 与 IBL 的亮度比值 $\text{gi\_vis} = \text{clamp}(L_{\text{scgi}} / L_{\text{ibl}}, 0, 1)$ 估算大尺度天空可见度，再套用 Lagarde 经验公式按视线角 `NoV` 和感知粗糙度对 `ibl_specular` 做平滑压暗（关掉该开关时 `ibl_specular` 原样保留）。

## 哪些像素吃 IBL，哪些像素吃 SCGI

下图直观展示了不同渲染路径下，环境光项分别被哪一层接管：

![环境光项的替换范围：IBL 覆盖不透明与透明；SCGI 只覆盖不透明 Volume 内的漫反射；背景与调试模式不接](../_assets/scgi-ambient-replacement-scope.png)

把所有像素分成五类，一目了然：

| 渲染路径 | IBL 开启（SCGI 关闭） | SCGI 同时开启 | 原因 |
|---|---|---|---|
| 不透明像素，在 Volume 内 | SH-L2 / 16 桶漫反射 + 预滤波高光 | 漫反射按覆盖率换成表面缓存，高光沿用 IBL（可选叠加间接高光遮蔽） | 同时具备 G-buffer 几何信息与世界空间缓存 |
| 不透明像素，在 Volume 外 | SH-L2 / 16 桶漫反射 + 预滤波高光 | `cov = 0`，自动回退到 IBL 基线 | 超出体素级联范围，没有 cell/patch 可查 |
| 半透明像素（前向绘制） | SH-L2 / 16 桶漫反射 + 预滤波高光 | 仍走 IBL，不接 SCGI | 不写 G-buffer，没有参与屏幕侧缓存查表 |
| 背景像素（远平面） | 9.1 物理天空背景（受 `sky_enabled` 控制） | 不接 | 没有物体表面 |
| 调试显示模式（Unlit / Normal 等） | 旁路直出，不做正常合成 | 不接 | 保持调试视图纯净无失真 |

## 为什么全局环境光也随物体朝向与材质而变

容易产生一个错觉：既然 IBL 在整个场景里只有一份全局环境图，是不是所有物体拿到的环境光都一样？并不是：

- **漫反射随像素法线变化**：同一套 SH-L2 系数或 16 桶查找表，朝上的地板拿到的是偏蓝的天光，朝下的天花板拿到的是偏暖的地面反射光，垂直墙面拿到的是地平线附近的柔和漫射光。
- **高光随观察角度与粗糙度变化**：镜面反射按反射向量 $\mathbf{R}$ 与粗糙度采不同区域和模糊级别的预滤波贴图，抛光金属和哑光砖墙的效果截然不同。
- **最终还要乘各自材质的 `diffuseColor` 与 $F_0$**：不同颜色、不同金属度的物体对同一份环境光做出完全不同的响应。

SCGI 在此基础上往前再跨一步：它不仅随法线变，还随**三维空间位置**变（每个体素格子都有自己的局部受光与遮挡状态），让阴影角落真正变暗、让红墙把暖色反弹到旁边的白墙上。

## 间接光数据来源的演进阶梯

从天空背景到完整表面缓存，四步演进各自解决了不同的问题：

| 阶段 | 不透明漫反射来源 | 间接高光来源 | 是否有空间位置变化 | 主要成本来源 |
|---|---|---|---|---|
| 9.1 物理天空 | 常量 `albedo * ambient` | 无 | 无 | 仅背景像素跑一次解析大气散射 |
| 9.2 天空盒 IBL | 天空 cubemap → SH-L2 | 预滤波 cubemap + DFG LUT | 无（只随法线变化） | 仅在天空/太阳参数变化时触发重烘 |
| 9.3 GlobalProbe | 同一张天空 cubemap → 16 × RGBL1 桶（可选模式 / 远场兜底） | 同 9.2 | 无（只随法线变化） | 每桶 32 次采样（共 512 次），随捕获顺带算完 |
| 9.7 SCGI 注入 | Volume 内用 cell/patch 表面缓存；Volume 外回退 IBL | 同 9.2（可叠加间接高光遮蔽） | 有（逐 patch 记录局部遮挡与色渗） | 取决于活跃 patch 数与四分之一屏分辨率，不随场景实例数暴涨 |

顺带强调一点：9.3 的 GlobalProbe 16 桶并不是“比 SH-L2 更精确的升级版”，它是一种与 SCGI patch 同构的方向类别查找表，方便远场回退时共用数据格式；默认 IBL 漫反射模式仍是平滑无接缝的 SH-L2（详见 [SH 与光照探针](SH与光照探针.md)）。

## 别把 Cell 的 16 个槽和 GlobalProbe 的 16 个桶混为一谈

两处设计都用了“4×4 八面体方向网格 = 16”，但指代的东西完全不同：

- **世界空间 Cell 的 16 个槽**：住在 Volume 内部的每个三维体素格子里，代表“这个体素里 16 种不同法线朝向的表面可以各自挂一个 patch 指针”，指向全局共享的 patch 池。它解决的是薄墙两侧或转角处“同一格子里不同朝向的表面互不串光”的问题。
- **GlobalProbe 的 16 个桶**：整个场景全局只有一份（按 WGSL 16 字节对齐占 `1 KB`），把无限远天空按 16 种法线朝向各自预投影成一套 `RGBL1` 系数，不含任何空间位置信息，只作为 Volume 外的远场回退或 IBL 备选编码。

详细的结构对比图与推导见 [SH 与光照探针](SH与光照探针.md)。

## 在 ash_renderer 中的现行源码锚点

- 延迟合成与 SCGI 注入（`ibl_environmental`、`apply_scgi`）：`ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`
- 透明前向 IBL 注入：`ash_renderer/shaders/scene/transparent/transparent_forward.wgsl`
- 物理天空与 IBL 公共函数：`ash_renderer/shaders/common/sky.wgsl`、`ash_renderer/shaders/common/ibl.wgsl`、`ash_renderer/shaders/common/octahedral.wgsl`
- IBL 烘焙着色器与宿主模块：`ash_renderer/shaders/scene/ibl/`（`sky_capture.wgsl`、`sh_project.wgsl`、`sh_reduce.wgsl`、`prefilter.wgsl`、`brdf_lut.wgsl`、`global_probe.wgsl`）、`ash_renderer/src/render/passes/ibl/`
- SCGI 屏幕查表、滤波、上采样与宿主模块：`ash_renderer/shaders/scene/gi/`（`screen_gather.wgsl`、`denoise.wgsl`、`upsample.wgsl` 等）、`ash_renderer/src/render/passes/gi/`
- 帧 UBO（352 B，含 `ibl_enabled`、`ibl_mode`、`ibl_intensity` 与 `scgi` 参数）：`ash_renderer/shaders/common/frame.wgsl`、`ash_renderer/src/render/resident/tables/frame_uniforms.rs`
- 施工计划溯源：[9.2 天空盒 IBL 施工计划](../../开发步骤/9-表面缓存全局光照/9.2-天空盒IBL/施工计划：天空盒IBL.md)、[9.3 GlobalProbe 方向桶施工计划](../../开发步骤/9-表面缓存全局光照/9.3-GlobalProbe方向桶/施工计划：GlobalProbe方向桶.md)、[步骤 9 八段拆解总计划](../../开发步骤/9-表面缓存全局光照/施工计划：天空盒、IBL 与表面缓存全局光照八段拆解.md)
