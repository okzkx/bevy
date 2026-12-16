# Unity PBR 调研：材质模型、BRDF 与 IBL

同样给表面填一份基础颜色（albedo），涂在金属上和涂在塑料上，看到的高光却完全不同：金属的高光会染上自身的颜色，而塑料的高光几乎总是光源的白色。如果想在自研渲染器里实现 PBR（Physically Based Rendering，基于物理的渲染），就必须先弄清楚材质参数怎么换算成反射率、直接光照公式怎么选、环境反射怎么算。这篇对照 Unity URP（Universal Render Pipeline，通用渲染管线）的一线源码，把这套模型逐层拆开，帮你决定自研渲染器要对齐移动端简化版，还是直接采用完整的物理公式。

**URP 的 PBR 是一套为移动端精简过的实用近似：它用一次线性插值统一金属和非金属的反射率，把直接光高光的三个物理项压成一条合并公式，并用解析式替代环境反射的查找表——在桌面 GPU 上做自研渲染器时，可以借鉴它的参数组织方式，但直接光和环境光不必背负移动端的妥协。**

## 材质参数怎么换算成反射率

以下内容全部逐行核对自 URP 的 `master` 分支源码，材质换算与直接光公式来自 [BRDF.hlsl](https://raw.githubusercontent.com/Unity-Technologies/Graphics/master/Packages/com.unity.render-pipelines.universal/ShaderLibrary/BRDF.hlsl)。先说清一个核心词：BRDF（双向反射分布函数）描述的是“从某个方向射来的光，有多少会反射到眼睛看过去的方向”。

材质表面常用三个基础参数：`albedo`（表面基础颜色）、`metallic`（金属度，0 代表非金属，1 代表金属）和 `smoothness`（光滑度，0 最粗糙，1 最光滑）。还有一个关键量叫 `F0`（正面垂直看向表面时的基础反射率）。URP 的 `InitializeBRDFData` 通过 `_SPECULAR_SETUP` 开关支持两种工作流：

- **Metallic（金属度）工作流（默认）**：
  - 非金属的基础反射率统一取常数 `0.04`（源码里叫 `kDielectricSpec`）。
  - 反射率占比 `reflectivity = 1 − oneMinusReflectivity`，其中 `oneMinusReflectivity = (1 − 0.04) − metallic × (1 − 0.04)`。
  - 漫反射颜色：`brdfDiffuse = albedo × oneMinusReflectivity`，金属度为 1 时漫反射几乎归零。
  - 镜面基础反射率：`brdfSpecular = lerp(float3(0.04, 0.04, 0.04), albedo, metallic)`（`lerp` 表示线性插值）。也就是说，纯金属的 `F0` 直接取 `albedo`，非金属不管颜色多亮都固定在 `0.04`，中间状态按金属度线性过渡。物理上并不存在“半金属”，但这套写法很适合美术绘制过渡边缘，已成为行业通行做法。
- **Specular（高光色）工作流**：
  - 美术直接画一张镜面贴图当作 `F0`，漫反射取 `brdfDiffuse = albedo × (1 − max(specular.r, g, b))`。
  - 艺术自由度高，但很容易调出违背能量守恒、不真实的参数组合。

## 算光照前，URP 先把粗糙度折进 BRDFData

粗糙度在 PBR 里要经过两步换算：先从光滑度取反得到感知粗糙度（`perceptualRoughness = 1 − smoothness`），再平方得到真正参与物理公式的粗糙度 $\alpha$。之所以多做一次平方，是因为人眼对光滑度变化的感受接近线性，直接把平方后的 $\alpha$ 暴露给滑杆，美术拖动起来会觉得“前一半没变化、后一半突变”。

为了避免场景里每算一盏灯都重复做这些运算，URP 在进入灯光循环前，先把跟光源方向无关的量提前算好塞进 `BRDFData` 结构体：

```hlsl
perceptualRoughness = 1.0 - smoothness;
roughness (α)       = max(perceptualRoughness * perceptualRoughness, HALF_MIN_SQRT); // 防止半精度浮点下溢
roughness2          = α * α;
grazingTerm         = saturate(smoothness + reflectivity); // 掠射角方向的反射率上界
normalizationTerm   = α * 4.0 + 2.0;                       // 拆成乘加指令的合并系数
roughness2MinusOne  = α * α - 1.0;
```

这里有几个实现细节值得留意：

- `half` 是移动端常用的 16 位半精度浮点，很容易算着算着就溢出或变成 0，所以源码专门用 `HALF_MIN_SQRT` 给 $\alpha$ 垫底。
- `saturate` 的作用是把数值钳制在 `[0, 1]` 之间；`normalizationTerm` 写成 `α * 4 + 2`，是为了贴合 GPU 硬件的单条乘加指令（MAD）。
- 当材质开启 `_ALPHAPREMULTIPLY_ON`（半透明混合）时，只把漫反射项乘上透明度 `alpha`，镜面反射保留全量。这符合日常经验——透明玻璃虽然透光，但表面依然能映出完整的灯光高光。

## 直接光反射：URP 用了为移动端简化的公式

先用白话拆解微表面模型（Cook-Torrance 框架）里的三块核心组件：

- **D（法线分布函数，常用 GGX）**：表面在显微镜下布满无数凹凸微面，D 负责描述有多少微面正好朝向能把光反射进眼睛的方向，决定了高光斑的形状和拖尾。
- **V / G（几何遮挡与可见性项，常用 Smith）**：微面凹凸不平，有的会被旁边凸起挡住光线或视线，V 负责算掉被挡住的比例。
- **F（菲涅尔项，常用 Schlick 近似）**：观察角度越倾斜（掠射角），表面反射率越高，哪怕粗糙的桌面斜着看也会泛白反光。

URP 的直接光镜面反射并没有套用完整的 Cook-Torrance，而是采用了 ARM 在 SIGGRAPH 2015 移动端课程（*Optimizing PBR for Mobile*）里提出的简化版：保留标准的 GGX 法线分布 D，但把几何遮挡 V 和菲涅尔 F 合并成一条经验近似（Kelemen-Szirmay-Kalos 变体）。

`DirectBRDFSpecular` 的核心代码非常短：

```hlsl
// 标准 GGX 法线分布：D = α² / (NoH² * (α² - 1) + 1)²
// V × F 合并近似：V * F ≈ 1 / (LoH² * (α + 0.5))
// 合并分母后乘上 normalizationTerm = α * 4 + 2（即 (α + 0.5) * 4）
float d = NoH * NoH * roughness2MinusOne + 1.00001;
half specularTerm = roughness2 / (d * d * max(0.1, LoH * LoH) * normalizationTerm);
```

这条简化公式有三个特点和妥协：

- **不是完整的 Smith 几何遮挡**：在光滑表面（低粗糙度）上观感很接近完整公式，但到了中等和较高粗糙度，高光的形状和亮度会与完整的 Smith-GGX 出现肉眼可见的偏差。
- **针对半精度做的数值保护**：`max(0.1, LoH * LoH)` 是为了防止分母太小把半精度浮点撑爆；在纯 `half` 平台上，URP 还会把 `specularTerm` 钳制在 `[0, 1000]`（源码注释写明，原本上限是 100，后来为了贴近单精度浮点的亮部观感提高到了 1000）。
- **漫反射只用最简单的 Lambert**：最终直接光输出为 `brdfData.diffuse * lightColor * NoL + specularTerm * brdfData.specular * lightColor * NoL`，没有引入计算更贵的 Disney 漫反射。

作为对照，Unity 的高清渲染管线 HDRP（High Definition Render Pipeline）在标准材质上走的就是完整的 GGX 分布 + 高度相关 Smith 可见性 + Schlick 菲涅尔，还会按材质类别（标准、布料、清漆等）切换不同的反射模型。自研桌面渲染器完全不需要为了省几条指令去套 URP 的移动端近似。

## 间接镜面反射：用解析公式省掉查找表

现实里照亮物体的不只是几盏灯，还有来自四面八方的环境光。IBL（Image-Based Lighting，基于图像的照明）就是把周围环境拍成一张六面立方体贴图（cubemap），再把它当成光源来照亮物体。环境镜面反射的经典做法是 Brian Karis 提出的 split-sum（拆分求和近似）：把积分拆成两半提前算好，一半是按不同粗糙度预先模糊好的环境立方体贴图（每一档模糊存成一级 mip 缩小图），另一半是一张预积分的二维查找表（2D BRDF LUT），着色时各采一次再相乘。

URP 的环境光照写在 [GlobalIllumination.hlsl](https://raw.githubusercontent.com/Unity-Technologies/Graphics/master/Packages/com.unity.render-pipelines.universal/ShaderLibrary/GlobalIllumination.hlsl) 里。它沿用了 split-sum 的思想，但为了在移动端再省一张查找表和一次纹理采样，直接用一条解析公式拟合了 BRDF 积分项：

```hlsl
// EnvironmentBRDFSpecular 的核心近似：
surfaceReduction = 1.0 / (α * α + 1.0);
specularEnv = surfaceReduction * lerp(F0, grazingTerm, fresnelTerm);
```

围绕这套环境反射，URP 还有四处值得注意的工程处理：

- **解析拟合的取舍**：粗糙度只通过 `surfaceReduction` 这个标量压暗反射，菲涅尔通过 `grazingTerm` 在边缘抬亮。省掉了一张 2D 查找表，代价是边缘掠射角的准确度比查表略差一些。
- **模糊层级的选择曲线**：挑哪一级 mip 时，公式 `mip = perceptual * (1.7 - 0.7 * perceptual) * levelCount`（来自核心包的 `ImageBasedLighting.hlsl`）吃的是感知粗糙度 `perceptualRoughness`，而不是平方后的 $\alpha$。
- **反射探针混合与盒投影**：探针（Probe）是提前摆在场景里的环境光采样点。URP 允许每个物体同时读两个探针贴图（`unity_SpecCube0` 和 `unity_SpecCube1`），按物体到包围盒各面的距离算权重混合；权重更高或体积更小的主导探针会压缩另一方的占比，总权重不到 `0.99` 时，剩下的补给全局环境贴图。室内场景还会开启盒投影（`BoxProjectedCubemapDirection`），把反射射线和探针包围盒求交、重新修正采样方向，避免“无限远环境贴图在室内反射穿帮”。
- **屏幕空间反射回退**：在 `GlossyEnvironmentReflection` 里，如果开启了 SSR（Screen Space Reflections，利用当前屏幕画面估算反射），就按透明度把 SSR 结果和反射探针混合，屏幕里找不到的反射区域自动回退到探针。

另外，在 Unity 的 GPU Resident Drawer（GPU 驱动渲染路径）下，烘焙光贴图（lightmap）会走纹理数组（`unity_Lightmaps` 配合索引 `unity_LightmapIndex`），普通路径则绑定单张纹理。数组路线虽然能减少合批被打断，但在部分 GPU 上不够灵活——这也正好说明，使用 bindless 纹理表（把大量贴图放进一张大数组里，着色器直接拿编号去读）可以彻底消掉这种两套路径并存的麻烦。

## 环境漫反射的四种来源

打开同一份 `GlobalIllumination.hlsl`，可以看到 URP 把漫反射环境光按宏拆成了四种来源：

1. **球谐（SH）光照探针**：SH（Spherical Harmonics，球谐函数）可以用很少几个系数就把四面八方的柔和光照压缩存下来，阶数越高（L0 / L1 / L2）保留的方向细节越多。URP 用 7 个寄存器存系数，在混合模式（`EVALUATE_SH_MIXED`）下把 L2 放在逐顶点算、L0 和 L1 放在逐像素算，或者全部逐像素求值。
2. **烘焙光贴图（Lightmap）**：提前把静态场景的间接光烘焙进纹理。分为只存颜色的普通光贴图，以及额外配一张主方向贴图的方向光贴图（`SampleDirectionalLightmap`）；在 GPU 驱动模式下同样打包进纹理数组。
3. **自适应探针体（APV）**：Unity 6 的新主力，由系统按几何密集程度自动在空间里铺设可细分的探针网格，着色时调用 `EvaluateAdaptiveProbeVolume` 逐像素采样，并支持配合探针遮挡来减少漏光。
4. **屏幕空间辐照度（`_SCREEN_SPACE_IRRADIANCE`）**：用于承接 SSGI（屏幕空间全局光照）或 SCGI（表面缓存全局光照）输出的全屏间接光纹理，直接按像素坐标读取（`LOAD`，不走纹理过滤）。它只服务不透明物体，半透明物体依然回退到环境探针。

## 灯光衰减，以及烘焙与实时阴影怎么共存

光源循环和衰减公式来自 [RealtimeLights.hlsl](https://raw.githubusercontent.com/Unity-Technologies/Graphics/master/Packages/com.unity.render-pipelines.universal/ShaderLibrary/RealtimeLights.hlsl)。URP 把主方向光单独算（配实时阴影贴图），其余附加点光和聚光灯在像素着色器里逐盏循环；如果开启了 Forward+（先按屏幕块把灯光分组，再逐像素只算本块内的灯），附加光就会从结构化缓冲 `_AdditionalLightsBuffer` 里按索引读取。

- **距离衰减**：为了和 Unity 离线烘焙器的衰减一致，并保证在照明半径 `range` 边缘平滑归零而不突兀截断，公式在平方反比外面套了一层平滑窗口：

```hlsl
// x = 1 / range²，提前算好放进灯光参数里；rcp 表示取倒数
lightAtten   = rcp(distanceSqr);
smoothFactor = saturate(1.0 - (distanceSqr * x) * (distanceSqr * x));
smoothFactor = smoothFactor * smoothFactor;
return lightAtten * smoothFactor;
```

- **聚光灯锥角衰减**：把光照方向与聚光轴的点积 `SdotL` 按内外锥角余弦做线性映射 `(SdotL − cosOuter) / (cosInner − cosOuter)`，重排成乘加形式 `SdotL * a + b` 后钳制并**平方**输出，实现内锥全亮、外锥边缘柔和衰减到零。
- **烘焙光照与实时阴影共存**：在 Subtractive（减法）和 ShadowMask 模式下，场景需要同时保留烘焙好的柔和光照和动态物体的实时阴影。`SubtractDirectMainLightFromLightmap` 的做法很直观：算出主方向光的漫反射贡献，乘上阴影遮蔽比例 `(1 − shadowAttenuation)`，直接从烘焙光贴图里减掉，再钳制到阴影底色 `_SubtractiveShadowColor`，最后和原值取更暗的那一个。这样就能在一张已经烘焙了太阳光的贴图上，叠加出动态物体的实时影子。

## 能量守恒、多重散射与白炉测试

URP 的能量守恒只做了第一层粗略拆分：用 `diffuse × (1 − reflectivity)` 把原本要反射掉的那部分能量从漫反射里扣出去。它没有做镜面与漫反射之间的二阶耦合（比如高光反射在掠射角变强时，漫反射并没有相应变暗），也**没有做多重散射补偿**。

什么叫多重散射补偿？当表面非常粗糙时，光线打进微观凹槽里弹一次弹不出来，还会在凹槽里再弹第二、第三次才射向眼睛。标准的单次散射微表面公式只算了第一次反弹，把后面弹出来的能量都弄丢了，结果就是粗糙金属看起来会比真实物理情况暗一截，饱和度也会偏低。

可以参考 Embark Studios 的实验渲染器 Kajiya 的做法：在光线追踪反射时采用 VNDF（可见法线分布）采样，如果抽出来的反射方向一头扎进了表面内部，说明发生了微表面遮挡，就重新投一次方向来模拟后续反弹（Heitz 等人在 2016 年证明，多次散射的方向分布依然接近原 BRDF 形状）；末端再靠预积分补偿项补回丢失的能量，并还原金属多次弹射带来的色彩饱和度提升。

验证整套 PBR 和环境光管线是否能量守恒，最可靠的第一道验收是**白炉测试（White Furnace Test）**：把环境贴图设为均匀的纯白色，给测试球体也赋上纯白基础色，分别把粗糙度和金属度从 0 拉到 1。如果公式严格守恒，无论参数怎么变，球体都应该和纯白背景融为一体，既不会变暗露边，也不会亮到过曝。

## 对 ash_renderer 的参考价值与现行做法

对照 URP 的取舍，`ash_renderer` 在桌面 Vulkan 环境下做出了更贴合自身定位的选择，目前已落地对应模块：

1. **材质模型对齐金属度工作流，保留桌面级精度**：基础色在输入时完成 sRGB 到线性空间的解码，光照全程在线性空间计算，输出给交换链（UNORM 底板搭配 SRGB 视图）时由硬件只做一次 sRGB 编码。
2. **直接光直接上完整微表面模型**：WGSL（WebGPU 着色语言）下都是全精度 32 位浮点，没有移动端的半精度压力，因此 `ash_renderer/shaders/common/brdf.wgsl` 没有照抄 URP 的简化近似，而是直接实现了完整的 `D_GGX`、高度相关 `V_SmithGGXCorrelated` 与 `F_Schlick`（参考 Filament），外加 Lambert 漫反射与平滑窗口距离衰减。
3. **IBL 走完整的预滤波 + 2D 查找表路线**：没有用 URP 的解析近似，而是在 `ash_renderer/shaders/scene/ibl/` 下完整实现了天空捕获（`sky_capture.wgsl`）、按粗糙度预滤波环境贴图（`prefilter.wgsl`）和 2D BRDF 查找表（`brdf_lut.wgsl`）。
4. **球谐作为环境漫反射的公共接口**：`ash_renderer/shaders/scene/ibl/sh_project.wgsl` 与 `sh_reduce.wgsl` 负责产出 L2 球谐环境漫反射；当后续接入表面缓存全局光照（SCGI，`ash_renderer/src/render/passes/gi/`）时，像素着色端依然沿用球谐与屏幕辐照度的统一接口，直接替换间接光来源即可，无需推倒材质着色逻辑。

## 来源清单

- [URP BRDF.hlsl](https://raw.githubusercontent.com/Unity-Technologies/Graphics/master/Packages/com.unity.render-pipelines.universal/ShaderLibrary/BRDF.hlsl)（直接光、预计算结构与金属工作流逐行核对）
- [URP GlobalIllumination.hlsl](https://raw.githubusercontent.com/Unity-Technologies/Graphics/master/Packages/com.unity.render-pipelines.universal/ShaderLibrary/GlobalIllumination.hlsl)（IBL、探针混合、盒投影、球谐与光贴图）
- [URP RealtimeLights.hlsl](https://raw.githubusercontent.com/Unity-Technologies/Graphics/master/Packages/com.unity.render-pipelines.universal/ShaderLibrary/RealtimeLights.hlsl)（灯光衰减函数与光照抽象）
- [kajiya GI overview](https://github.com/EmbarkStudios/kajiya/blob/main/docs/gi-overview.md)（多重散射 VNDF 重掷与预积分补偿）
- *Optimizing PBR for Mobile*（ARM，SIGGRAPH 2015 Mobile Course）——URP 源码注释中指明的 V×F 简化近似出处
