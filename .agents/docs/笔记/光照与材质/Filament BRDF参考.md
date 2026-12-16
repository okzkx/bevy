# Filament 源码参考：标准模型 BRDF 与多光源

在为 `ash_renderer` 移植 Filament 标准光照模型时，曾经踩过一个隐蔽的坑：照抄 `computeF0` 时漏掉了一行参数换算。`computeF0` 第三个参数要的是已经换算好的非金属基础反射率（`reflectance` 默认为 `0.5`，换算后是 `0.04`），结果把材质原值 `0.5` 直接传了进去，导致所有非金属表面的垂直反射率暴涨到 50%，受光面整片叠着一层白灰高光（直到 8.6.5 才排查修复）。

**Filament 标准模型的直接光由四个核心函数拼成：微表面法线分布 `D_GGX`、几何可见性 `V_SmithGGXCorrelated`、菲涅尔反射 `F_Schlick`，再加上 `Lambert` 漫反射；移植时公式本身并不复杂，真正容易出错的是把材质参数喂进这些函数之前的换算步骤。**

## BRDF 的桌面端默认组合是什么

BRDF（双向反射分布函数，用来描述光线从某个方向射到表面后，往观察方向反射多少能量的数学公式）通常分成两部分：**漫反射项（diffuse）**和**镜面高光项（specular）**。

在 Filament 源码（`shaders/src/surface_brdf.fs`）里，桌面端（`ShaderModel::DESKTOP`，对应 `FILAMENT_QUALITY_HIGH`）的默认组合非常明确：

- **镜面法线分布 `D`**：`D_GGX`（衡量微表面里有多少小镜面的朝向正好能把光反射到眼睛里）。
- **镜面几何可见性 `V`**：`V_SmithGGXCorrelated`（衡量微表面凹凸之间互相遮挡的损耗，使用 Heitz 2014 的高度相关完整版，已经顺带除掉了传统公式分母里的 $4(\mathbf{n}\cdot\mathbf{v})(\mathbf{n}\cdot\mathbf{l})$）。
- **镜面菲涅尔 `F`**：`F_Schlick(f0, f90, VoH)`（衡量不同观察角度下的反射率变化：正看反射弱，斜着掠射看反射强）。
- **漫反射 `Fd`**：`Lambert`（最简洁的均匀漫反射 $\frac{1}{\pi}$）。**注意：Burley 漫反射不是默认选项**，只是宏 `BRDF_DIFFUSE` 的可选替代项。

Filament 源码中的默认宏选择如下：

```glsl
#define BRDF_DIFFUSE                DIFFUSE_LAMBERT      // Burley 是可选项，默认用 Lambert

#if FILAMENT_QUALITY < FILAMENT_QUALITY_HIGH
#define BRDF_SPECULAR_V             SPECULAR_V_SMITH_GGX_FAST
#else
#define BRDF_SPECULAR_V             SPECULAR_V_SMITH_GGX // 桌面端默认走完整版
#endif
#define BRDF_SPECULAR_D             SPECULAR_D_GGX       // 各档位相同
#define BRDF_SPECULAR_F             SPECULAR_F_SCHLICK   // 各档位相同
```

不同质量档位的区别在于：`ShaderModel::DESKTOP` 默认对应 `HIGH` 档，所以几何项 `V` 走完整的 Smith 高度相关公式；而移动端默认是 `LOW` 档，会把 `V` 换成 Hammon 2017 的快速近似版本（`FAST`），同时把菲涅尔里的掠射反射率 `f90` 写死为 `1.0`，省去一次点积运算。`ash_renderer` 直接对齐桌面端完整组合。

## 进入光照计算前的材质参数换算

在逐个光源循环之前，材质的原始属性必须先做一次预处理（对应 Filament 的 `surface_material.fs` 与 `surface_shading_lit.fs` 里的 `getStandardPixelParams`）：

```glsl
float perceptualRoughnessToRoughness(float p) { return p * p; }   // α = perceptual²
#define MIN_PERCEPTUAL_ROUGHNESS 0.045    // 桌面端下限；移动端为 0.089（防 fp16 下溢）
#define MIN_ROUGHNESS            0.002025 // = 0.045²
#define MIN_N_DOT_V 1e-4                  // clampNoV 下限，防掠射角除零

pixel.perceptualRoughness = clamp(material.roughness, MIN_PERCEPTUAL_ROUGHNESS, 1.0);
pixel.roughness           = perceptualRoughnessToRoughness(pixel.perceptualRoughness);
pixel.diffuseColor        = computeDiffuseColor(baseColor, metallic);  // = baseColor * (1 - metallic)
float reflectance         = computeDielectricF0(material.reflectance); // = 0.16 * r²，默认 0.5 -> 0.04
pixel.f0                  = computeF0(baseColor, metallic, reflectance);
```

这里有五条不能省略的规则：

- **感知粗糙度与计算粗糙度要平方换算**：美术和 glTF 材质里填写的 `roughnessFactor`（以及贴图里的值）都是**感知粗糙度**（`perceptualRoughness`），因为这样拉滑杆时高光变化看起来更线性；而带入 `D` 和 `V` 函数计算时，必须先做一次平方得到物理粗糙度 $\alpha = p^2$。同时桌面端必须把感知粗糙度钳制在不低于 `0.045`（即 $\alpha \ge 0.002025$），避免镜面高光退化成数学奇点。
- **非金属基础反射率必须先经 `0.16 * r²` 换算**：材质参数 `reflectance` 的默认值是 `0.5`，它代表的是空气到常见塑料/漆面（折射率约 1.5）的标定滑杆值，必须先通过 `computeDielectricF0` 换算成 $F_0 = 0.16 \times 0.5^2 = 0.04$，再传给 `computeF0`：

$$
\text{diffuseColor} = \text{baseColor} \cdot (1 - \text{metallic})
$$

$$
F_0 = \text{baseColor} \cdot \text{metallic} + \left(0.16 \cdot r^2\right) \cdot (1 - \text{metallic})
$$

  当 `reflectance = 0.5` 时，这与 Unity 的 `lerp(0.04, albedo, metallic)` 完全等价。纯金属（`metallic = 1`）没有漫反射，高光颜色直接取 `baseColor`；非金属（`metallic = 0`）的高光颜色是无色的 `0.04`。
- **漏掉换算就会整片发灰**：如果把 `reflectance = 0.5` 直接喂给 `computeF0`，非金属会拥有 50% 的白色镜面反射，画面立刻失去材质饱和度。
- **法线贴图在缺切线时的处理**：很多 glTF 资产不包含顶点切线属性（`TANGENT`），Bevy 加载器也不会自动补全。`ash_renderer` 采用屏幕空间导数（`dpdx`、`dpdy`，Schüler 2015 提出的余切框架算法）现场推导切线空间（详见 [8.2.1 施工记录](../../开发步骤/8-完整延迟渲染管线/8.2-FilamentBRDF与多光源/8.2.1-施工记录：材质参数面扩容.md)）。使用时要注意两条限制：导数计算必须放在一致控制流内（分支和 `discard` 之外），且当 UV 导数为零时必须回退到几何法线。
- **视线点积要保底**：`NoV`（法线与视线方向的点积）全程使用钳制到不小于 `1e-4` 的值，防止掠射角下出现除零或 `NaN`。

## 直接光 BRDF 的四个核心函数

下面这四个函数逐式移植自 Filament 桌面端默认路径（`shaders/src/surface_brdf.fs`），在 `ash_renderer/shaders/common/brdf.wgsl` 中保留了相同的函数名，方便逐项核对数值。

### 1. 法线分布函数 `D_GGX`

GGX（Walter et al. 2007）的教科书标准形式为：

$$
D_{\text{GGX}}(\mathbf{n}, \mathbf{h}, \alpha) = \frac{\alpha^2}{\pi \left((\mathbf{n}\cdot\mathbf{h})^2 (\alpha^2 - 1) + 1\right)^2}
$$

Filament 把分母做了一次等价代数重排，写成 $k^2 / \pi$ 来减少除法，并加上了防止半精度浮点（fp16）溢出的上限 `453.5`：

```glsl
float D_GGX(float roughness, float NoH, const vec3 h) {
    float oneMinusNoHSquared = 1.0 - NoH * NoH;      // 移动端会改用 cross(N, h) 防止 fp16 精度丢失
    float a = NoH * roughness;
    float k = min(roughness / (oneMinusNoHSquared + a * a), 453.5);
    return k * (k * (1.0 / PI));
}
```

因为 $1 - (\mathbf{n}\cdot\mathbf{h})^2 + (\mathbf{n}\cdot\mathbf{h})^2 \alpha^2 = (\mathbf{n}\cdot\mathbf{h})^2 (\alpha^2 - 1) + 1$，它与教科书公式在数学上完全等价。

### 2. 高度相关几何可见性 `V_SmithGGXCorrelated`

Heitz 2014 给出的高度相关 Smith 可见性函数把阴影遮挡和分母因子 $4(\mathbf{n}\cdot\mathbf{v})(\mathbf{n}\cdot\mathbf{l})$ 合并在了一起：

$$
V(\mathbf{n}\cdot\mathbf{v}, \mathbf{n}\cdot\mathbf{l}, \alpha) = \frac{0.5}{(\mathbf{n}\cdot\mathbf{l})\sqrt{(\mathbf{n}\cdot\mathbf{v})^2(1 - \alpha^2) + \alpha^2} + (\mathbf{n}\cdot\mathbf{v})\sqrt{(\mathbf{n}\cdot\mathbf{l})^2(1 - \alpha^2) + \alpha^2}}
$$

Filament 实现如下：

```glsl
float V_SmithGGXCorrelated(float roughness, float NoV, float NoL) {
    float a2 = roughness * roughness;
    float lambdaV = NoL * sqrt((NoV - a2 * NoV) * NoV + a2);
    float lambdaL = NoV * sqrt((NoL - a2 * NoL) * NoL + a2);
    return 0.5 / max(lambdaV + lambdaL, 0.0000077);   // 防除零下限
}
```

注意这里的 `roughness` 已经是换算后的 $\alpha = p^2$，所以 `a2` 等于 $\alpha^2 = p^4$。中低档常用的 Hammon 2017 快速近似版本是 `0.5 / mix(2.0 * NoL * NoV, NoL + NoV, roughness)`，虽然本渲染器直接走完整版，但排查公式 bug 时常拿它做数值对照。

### 3. 菲涅尔反射 `F_Schlick`

Schlick 近似用五次方曲线模拟光线从垂直入射（反射率 $F_0$）过渡到 90° 掠射角（反射率 $f_{90}$）的过程：

$$
F(\mathbf{v}\cdot\mathbf{h}, F_0, f_{90}) = F_0 + (f_{90} - F_0)(1 - \mathbf{v}\cdot\mathbf{h})^5
$$

```glsl
vec3 F_Schlick(const vec3 f0, float f90, float VoH) {
    return f0 + (f90 - f0) * pow5(1.0 - VoH);
}

// 标准模型的 f90 计算：
float f90 = saturate(dot(f0, vec3(50.0 * 0.33)));    // 即 saturate(16.5 * (f0.r + f0.g + f0.b))
```

这样设置 `f90` 有个巧妙的物理效果：常见非金属的 $F_0 = (0.04, 0.04, 0.04)$，三通道之和乘 `16.5` 约等于 `1.98`，钳制后正好是 `1.0`；而极暗的金属或低反射微孔表面（$F_0$ 接近 `0`）对应的 `f90` 也会跟着降下来，避免在掠射角出现不自然的亮白边。

### 4. 漫反射项 `Fd_Lambert`

```glsl
float Fd_Lambert() { return 1.0 / PI; }
```

完整的漫反射项就是 `diffuseColor * Fd_Lambert()`，与粗糙度无关。Filament 代码里虽然也写了可选的 Burley（Disney）漫反射（`f90 = 0.5 + 2 * α * LoH²`，再乘两个方向的 `F_Schlick` 后除以 $\pi$），但桌面端默认走的就是简洁的 Lambert。

在 `ash_renderer` 中，`ash_renderer/shaders/common/brdf.wgsl` 提供了 `getStandardPixelParams` 和 `surfaceShading`，被不透明光照合成（`ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`）和透明前向绘制（`ash_renderer/shaders/scene/transparent/transparent_forward.wgsl`）共同调用，两侧的漫反射与高光公式完全一致。

## 单灯着色的组织方式：`surfaceShading`

把上面四项组装成一盏灯对单个像素的完整贡献，代码结构非常干净（对应 Filament 的 `surface_shading_model_standard.fs`）：

```glsl
vec3 surfaceShading(const PixelParams pixel, const Light light, float occlusion) {
    vec3 h = normalize(shading_view + light.l);
    float NoV = shading_NoV;                // 已钳制到 >= 1e-4
    float NoL = light.NoL;                  // 光源侧已做 saturate
    float NoH = saturate(dot(shading_normal, h));
    float LoH = saturate(dot(light.l, h));

    vec3 Fr = specularLobe(pixel, light, h, NoV, NoL, NoH, LoH) * pixel.energyCompensation;
    vec3 Fd = diffuseLobe(pixel, NoV, NoL, LoH);      // diffuseColor * Fd_Lambert()
    vec3 color = Fd + Fr;
    return (color * light.colorIntensity.rgb)
         * (light.colorIntensity.w * light.attenuation * NoL * occlusion);
}
```

阅读和移植这个函数时，抓住五个要点：

- **半程向量与点积每盏灯只算一次**：先求出半程向量 $\mathbf{h} = \text{normalize}(\mathbf{v} + \mathbf{l})$ 和四个余弦值，再统一喂给 `D`、`V`、`F`；材质换算则更靠前，在遍历所有光源的循环外部只做一次。
- **$\mathbf{n}\cdot\mathbf{l}$ 不放进单个分支，而是在最后统一相乘**：漫反射 `Fd` 和镜面高光 `Fr` 相加后再一起乘上光源颜色、强度、距离衰减、`NoL` 和材质遮蔽系数 `occlusion`。
- **背光或衰减归零的光源直接跳过**：只要 `NoL <= 0` 或 `attenuation <= 0`，直接跳过该光源，不做无意义的着色计算。
- **材质 AO 与环境 AO 分开处理**：这里的 `occlusion` 来自材质自身的 AO 贴图，直接乘在直接光贡献的末尾；环境光遮蔽（SSAO 和多跳 AO）则在循环外的间接光分支中处理。
- **多重散射能量补偿 `energyCompensation`**：传统单次散射微表面模型（`D * V * F`）在高粗糙度的金属表面会丢失一部分微表面之间反复弹射的能量，显得略暗。Filament 利用 IBL 的 DFG 查找表给出补偿系数 $1 + F_0 \cdot (\frac{1}{\text{dfg}.y} - 1)$。在 `ash_renderer/shaders/common/brdf.wgsl` 中，直接光目前仍取 `energyCompensation = 1.0`（未乘 DFG 补偿项），因此高粗糙度金属的直接高光会略暗一些，与早期设计预期一致。

## 多光源参数、衰减公式与数据存放方式

Filament 的光源定义分散在 `surface_lighting.fs`、`surface_light_directional.fs` 和 `surface_light_punctual.fs` 中。

### 光源结构与物理单位

```glsl
struct Light {
    vec4 colorIntensity;   // rgb 为线性颜色，w 为预曝光后的强度
    vec3 l;                // 从表面指向光源的单位向量
    float attenuation;     // 距离与聚光角衰减（方向光恒为 1）
    float NoL;             // saturate(dot(n, l))
    bool castsShadows;
    int shadowIndex;       // 阴影开关与索引位
    uint channels;         // 光照分层通道掩码，与物体通道做按位与过滤
};
```

Filament 给光源强度规定了清晰的物理单位：方向光用 **lux**（照度），点光源和聚光灯用 **candela**（发光强度），进入着色器前先乘一次相机曝光（`colorIntensity.w = intensity * exposure`）。Bevy 的 `DirectionalLight.illuminance` 同样采用 lux，可以直接对接；区别只在位置——Filament 把曝光提前乘进光源强度，而 `ash_renderer` 在合成着色器末尾统一乘上曝光常量 `EXPOSURE = 0.00016`（位于 `ash_renderer/shaders/common/brdf.wgsl`），只要没有数值溢出，标量乘在前面或后面在数学上等价。

### 点光源与聚光灯的衰减公式

点光源不仅遵循物理上的平方反比衰减 $1/d^2$，还在影响半径 `radius` 边缘乘了一个平滑归零窗口（防止光源在半径边界处突然截断出硬圈）：

$$
f_{\text{smooth}}(d, R) = \text{saturate}\!\left(1 - \left(\frac{d^2}{R^2}\right)^2\right)^2, \qquad \text{attenuation} = \frac{f_{\text{smooth}}(d, R)}{\max(d^2,\ 10^{-4})}
$$

```glsl
// 距离平滑窗口：falloff = 1 / radius²
float getSquareFalloffAttenuation(float distanceSquare, float falloff) {
    float factor = distanceSquare * falloff;
    float smoothFactor = saturate(1.0 - factor * factor);
    return smoothFactor * smoothFactor;
}

float getDistanceAttenuation(const vec3 posToLight, float falloff) {
    float distanceSquare = dot(posToLight, posToLight);
    float attenuation = getSquareFalloffAttenuation(distanceSquare, falloff);
    return attenuation / max(distanceSquare, 1e-4);       // 1 cm 半径保底，防除零
}

// 聚光灯角度衰减：内锥全亮，外锥平滑过渡到 0，输出取平方
float getAngleAttenuation(const vec3 lightDir, const vec3 l, const vec2 scaleOffset) {
    float cd = dot(lightDir, l);
    float attenuation = saturate(cd * scaleOffset.x + scaleOffset.y);
    return attenuation * attenuation;
}
```

### 光源数据怎么传给 GPU：Filament 与 ash_renderer 的做法对比

Filament 本身没有使用“常驻灯表”，它的方案是：

- **光源本体每帧打进 UBO 上传**：`LightManager` 在 CPU 侧把每盏灯打包成一个 `mat4`，放进每帧更新的 uniform 缓冲 `lightsUniforms`。因为现代场景里局部光源大多在几十到几百盏的量级，每灯 64 B，每帧上传的字节量远小于贴图流送。
- **空间分簇靠 froxel**：Filament 把视锥切成三维网格（froxel，即视锥体素），每帧在 CPU 侧把光源分配进对应的网格单元；着色时片元根据自身位置查网格，只遍历照得到当前格子的那几盏灯。

`ash_renderer` 在这一层做了一点自己的取舍：空间分簇同样是 3D Cluster（三维视锥分簇，不过改由 GPU 计算着色器 `shaders/gpu_driven/cluster_build.wgsl` 组装），而光源本体采用了**GPU 常驻灯表**（位于 `ash_renderer/src/render/passes/lighting/resources/light_store.rs`），分簇表通过存储缓冲槽引用灯表里的光源槽号。这样增删灯光时由灯表管理槽位，不需要每帧重复打包整份灯光数组。

## ash_renderer 中的实际落地对照

在 `ash_renderer` 里，这套标准模型已经完整落地，各部分的对应位置如下：

1. **核心 BRDF 与点光衰减**：`ash_renderer/shaders/common/brdf.wgsl` 完整移植了 `D_GGX`、`V_SmithGGXCorrelated`、`F_Schlick`、`Fd_Lambert`、`getSquareFalloffAttenuation`、`getDistanceAttenuation`、`getStandardPixelParams` 和 `surfaceShading`。变量命名对照关系为：Filament 的 `shading_view` / `light.l` / `h` 对应这里的 `V` / `L` / `H`，`NoV` / `NoL` / `NoH` / `LoH` 保持同名。
2. **材质采样与参数钳制**：`ash_renderer/shaders/common/mesh.wgsl` 里的 `sample_surface` 负责从贴图采样 `albedo`、`metallic`、`perceptual_roughness`、`occlusion` 和 `emissive`，并把感知粗糙度钳制在 `[0.045, 1.0]`。
3. **光照累积与透明层复用**：延迟合成着色器 `ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl` 与透明前向着色器 `ash_renderer/shaders/scene/transparent/transparent_forward.wgsl` 共用同一份 `surfaceShading` 和 3D Cluster 光源累加函数（`ash_renderer/shaders/common/cluster_lighting.wgsl`）。环境光（IBL / SCGI）放在直接光循环之外单独叠加。
4. **光源常驻与分簇**：光源存储位于 `ash_renderer/src/render/passes/lighting/resources/light_store.rs`，分簇缓冲与构建位于 `ash_renderer/src/render/passes/lighting/resources/cluster_table.rs` 和 `ash_renderer/src/render/passes/lighting/passes/cluster_build.rs`。
5. **曝光锚点**：`ash_renderer/shaders/common/brdf.wgsl` 里的 `EXPOSURE = 0.00016` 与完整版 ACES 色调映射的线性段对齐（具体校准过程见 [Filament 色调映射参考](Filament%20色调映射参考.md)）。

## 哪些内容不在本参考的移植范围内

- **渲染管线架构不同**：本参考只移植 Filament 标准模型的直接光 BRDF 函数与光源衰减公式，不照搬其前向渲染架构。Filament 是逐片元查 froxel 的前向渲染，而 `ash_renderer` 不透明物体走延迟渲染，只在“逐灯把 `(Fd + Fr) * NoL` 累加到结果色”的循环结构上保持一致。
- **其他着色模型未引入**：布料（cloth）、清漆（clearcoat）、次表面散射（subsurface）和折射（refraction）等扩展模型（Filament 中的 `surface_shading_model_*.fs`）不在标准模型移植范围内。
- **间接光部分另成独立模块**：IBL 漫反射球谐、高光预滤波、DFG 查找表与表面缓存全局光照见 [IBL 与无限远环境](IBL与无限远环境.md) 和 [SCGI 间接光注入端](SCGI间接光注入端.md)。
- **太阳不按面光源采样**：Filament 高画质档可选 `SUN_AS_AREA_LIGHT` 把太阳当圆盘面光做高光近似，本渲染器的方向光保持纯平行方向光口径。

## 来源与源码对照

- 参考源码：本地 Filament 检出 `F:\okzkx\filament`（commit `373190d49`，`rc/1.78.1-cut-31-g373190d49`），涵盖以下文件：
  - `shaders/src/surface_brdf.fs`（默认宏组合及 `D` / `V` / `F` / 漫反射函数）
  - `shaders/src/surface_material.fs` 与 `shaders/src/surface_shading_lit.fs`（粗糙度换算、下限常量、`computeDiffuseColor`、`computeDielectricF0`、`computeF0`、`getStandardPixelParams`）
  - `shaders/src/surface_shading_model_standard.fs`（`surfaceShading` 组织结构）
  - `shaders/src/surface_lighting.fs`、`surface_light_directional.fs`、`surface_light_punctual.fs`（`Light` 结构、距离与角度衰减、froxel 查询）
  - `libs/filamat/src/shaders/CodeGenerator.cpp`（桌面端质量档位映射）
  - `filament/include/filament/LightManager.h`（lux / candela 光度单位定义）
  - `libs/gltfio/src/AssetLoader.cpp`（glTF 粗糙度与金属度参数直传）
- 项目对应文档：[步骤 8.2 README](../../开发步骤/8-完整延迟渲染管线/8.2-FilamentBRDF与多光源/README.md)、[Unity PBR 调研](Unity%20PBR%20调研.md)
- 项目对应实现：`ash_renderer/shaders/common/brdf.wgsl`、`ash_renderer/shaders/common/mesh.wgsl`、`ash_renderer/shaders/common/cluster_lighting.wgsl`、`ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`、`ash_renderer/shaders/scene/transparent/transparent_forward.wgsl`、`ash_renderer/src/render/passes/lighting/resources/light_store.rs`
