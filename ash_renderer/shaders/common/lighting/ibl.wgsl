// 环境光照（IBL）公共片段：立方体面 ↔ 方向映射、SH-L2 辐照度求值、GGX 重要性采样
// 与 split-sum 高光求值。不声明绑定：纹理/采样器/系数数组都由调用方作为参数传入，
// 导入方自己声明 `@group/@binding` 全局量。
//
// 口径：
// - 立方体面序按 Vulkan 约定：0=+X 1=-X 2=+Y 3=-Y 4=+Z 5=-Z；面内 u 向右、v 向下。
//   捕获（写面）与硬件 `textureSampleLevel(texture_cube)`（读面）必须同一约定，接缝
//   对不上就是这里写反了。
// - SH-L2 是 real SH（基函数表见 `sh_basis`），投影时把余弦卷积的 A_l 折进系数
//   （A0=π、A1=2π/3、A2=π/4），求值时不再乘——`sh_irradiance` 返回的就是辐照度 E(n)。
// - 高光走 split-sum：预滤波 cubemap（mip = perceptualRoughness × (mip 数−1)）× DFG LUT。
//   粗糙度必须用 **perceptualRoughness**（α = p² 直接喂 mip 会把粗糙面算得过锐）。
// #import lighting/brdf
// #import core/octahedral

// 预滤波 mip 上界 = 级数 − 1（与 `passes/ibl/resources/targets.rs` 的 IBL_MAX_MIP 同源）
const IBL_MAX_MIP: f32 = 8.0;

// ---- 立方体面 ↔ 方向 ----

// 面内 uv ∈ [0,1]² → 世界方向（单位向量）。逆表见 Vulkan 规范的 cube map 坐标一节：
// 面 +Y 的 (s,t) 映射到 (+x, +z)，面 ±X/±Z 的 t 轴都对齐 −y。
fn cube_face_direction(face: u32, uv: vec2f) -> vec3f {
    let sc = uv.x * 2.0 - 1.0;
    let tc = uv.y * 2.0 - 1.0;
    switch face {
        case 0u: { return normalize(vec3f(1.0, -tc, -sc)); }
        case 1u: { return normalize(vec3f(-1.0, -tc, sc)); }
        case 2u: { return normalize(vec3f(sc, 1.0, tc)); }
        case 3u: { return normalize(vec3f(sc, -1.0, -tc)); }
        case 4u: { return normalize(vec3f(sc, -tc, 1.0)); }
        default: { return normalize(vec3f(-sc, -tc, -1.0)); }
    }
}

// ---- SH-L2 ----

// real SH 的 9 个基函数（参数是单位方向；极轴取 z，与投影端同一张表）。
fn sh_basis(n: vec3f) -> array<f32, 9> {
    return array<f32, 9>(
        0.28209479,
        0.48860251 * n.y,
        0.48860251 * n.z,
        0.48860251 * n.x,
        1.09254843 * n.x * n.y,
        1.09254843 * n.y * n.z,
        0.31539157 * (3.0 * n.z * n.z - 1.0),
        1.09254843 * n.x * n.z,
        0.54627422 * (n.x * n.x - n.y * n.y),
    );
}

// l 带的余弦卷积系数 A_l（折叠进存储系数，求值不再乘）。
fn sh_band_factor(index: u32) -> f32 {
    if index == 0u {
        return PI;
    }
    if index < 4u {
        return 2.0 * PI / 3.0;
    }
    return PI / 4.0;
}

// 辐照度 E(n) = Σ C_lm·Y_lm(n)：`coeffs` 是已折叠 A_l 的 9 行（xyz = RGB，w 未用）。
fn sh_irradiance(n: vec3f, coeffs: array<vec4f, 9>) -> vec3f {
    let basis = sh_basis(n);
    var e = vec3f(0.0);
    for (var i = 0u; i < 9u; i = i + 1u) {
        e = e + coeffs[i].rgb * basis[i];
    }
    return e;
}

// ---- GlobalProbe 16 桶 ----

// 一个桶的 RGBL1 求值：存储系数已折 Y00/Y1 基常数（见 `global_probe.wgsl`），
// 求值式只剩 l0 + l1·n。桶索引由调用方算：`direction_to_bucket_index(n, 4u) * 4u`
//——storage 数组不能按值传参，这里只收该桶的 4 个 vec4（第 4 个分量 w 不用）。
fn probe16_eval(n: vec3f, l0: vec3f, l1x: vec3f, l1y: vec3f, l1z: vec3f) -> vec3f {
    return l0 + l1x * n.x + l1y * n.y + l1z * n.z;
}

// ---- 采样与预滤波 ----

// 以 n 为 z 轴的正交基（列 = 切线、副切线、法线）。
fn tangent_frame(n: vec3f) -> mat3x3f {
    // 挑选与 n 不平行的辅助轴，避免 cross 退化（n 接近 ±X 时换用 +Y）
    let helper = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), abs(n.x) > 0.99);
    let t = normalize(cross(helper, n));
    let b = cross(n, t);
    return mat3x3f(t, b, n);
}

// GGX（Trowbridge-Reitz）半程向量重要性采样：xi 两个均匀随机数，a = α = p²。
// 返回世界空间的 H（以 n 为极轴）。
fn importance_sample_ggx(xi: vec2f, n: vec3f, a: f32) -> vec3f {
    let phi = 2.0 * PI * xi.x;
    let cos_theta = sqrt((1.0 - xi.y) / max(1.0 + (a * a - 1.0) * xi.y, 1e-6));
    let sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));
    let h = vec3f(cos(phi) * sin_theta, sin(phi) * sin_theta, cos_theta);
    return normalize(tangent_frame(n) * h);
}

// 低差异序列（Hammersley）：x = i/N，y = 二进制反转。预滤波、DFG LUT 与 SH 投影
// 用同一实现，保证同一批方向在两处一致。
fn radical_inverse_vdc(bits_in: u32) -> f32 {
    var bits = bits_in;
    bits = (bits << 16u) | (bits >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return f32(bits) * 2.3283064365386963e-10;
}

fn hammersley(i: u32, n: u32) -> vec2f {
    return vec2f(f32(i) / f32(n), radical_inverse_vdc(i));
}

// 球面均匀采样：xi.x 决定 cosθ（z 均匀）、xi.y 决定方位角。SH 投影的自检参照
// （E_ref 的暴力余弦积分）与投影样本共用这条映射。
fn uniform_sphere(xi: vec2f) -> vec3f {
    let z = 1.0 - 2.0 * xi.x;
    let r = sqrt(max(1.0 - z * z, 0.0));
    let phi = 2.0 * PI * xi.y;
    return vec3f(r * cos(phi), r * sin(phi), z);
}

// ---- 环境项的两处防噪处理：不透明与透明共用，避免两侧重复 ----

// IBL 用的入射法线：双面几何（帘布/叶片）的背面法线朝外，dot(n,V)<0 时 DFG 落到掠射
// 端 A/B≈1，高光 ≈ 整张环境辐射——再叠法线贴图的逐像素抖动就是白点。这里翻到视向
// 侧；直接光不用它。
fn ibl_normal(n: vec3f, v: vec3f) -> vec3f {
    return select(n, -n, dot(n, v) < 0.0);
}

// IBL 高光粗糙度 + specular AA：法线贴图的高频细节逐像素改反射方向，而 mip 只由材质
// 粗糙度决定，管不住屏幕空间法线差值。用导数方差把粗糙度撑开（Toksvig 的屏幕空间
// 近似）：帘布/叶片的白点靠它撑平，平滑表面（导数近 0）的增量可忽略。
fn ibl_roughness(n: vec3f, perceptual_roughness: f32) -> f32 {
    let dn_x = dpdx(n);
    let dn_y = dpdy(n);
    let variance = dot(dn_x, dn_x) + dot(dn_y, dn_y);
    return clamp(sqrt(perceptual_roughness * perceptual_roughness + variance), 0.0, 1.0);
}

// ---- split-sum 高光 ----

// 预滤波 cubemap 采样：mip = perceptualRoughness × (mip 数−1)，硬件三线性在相邻
// 预滤波级之间插值。
fn ibl_prefiltered(
    env: texture_cube<f32>,
    samp: sampler,
    r: vec3f,
    perceptual_roughness: f32,
    max_mip: f32,
) -> vec3f {
    return textureSampleLevel(env, samp, r, perceptual_roughness * max_mip).rgb;
}

// DFG（split-sum 第二项）：x = A、y = B，坐标为 (NoV, perceptualRoughness)。
fn ibl_dfg(dfg: texture_2d<f32>, samp: sampler, no_v: f32, perceptual_roughness: f32) -> vec2f {
    return textureSampleLevel(dfg, samp, vec2f(no_v, perceptual_roughness), 0.0).rg;
}

// split_sum 综合：prefiltered(R) · (F0·A + B)。R = reflect(−V, n)。
fn ibl_specular(
    env: texture_cube<f32>,
    samp: sampler,
    dfg: texture_2d<f32>,
    n: vec3f,
    v: vec3f,
    no_v: f32,
    f0: vec3f,
    perceptual_roughness: f32,
    max_mip: f32,
) -> vec3f {
    let r = reflect(-v, n);
    let pre = ibl_prefiltered(env, samp, r, perceptual_roughness, max_mip);
    let ab = ibl_dfg(dfg, samp, no_v, perceptual_roughness);
    return pre * (f0 * ab.x + vec3f(ab.y));
}

/// IBL 高光的纯表达式抽取：入参是调用方已算好的 `n` / `no_v` / `p_ibl`，
/// 本函数只做「预滤波查表 × 强度」，不碰法线翻正与粗糙度撑开（避免导数口径变化）。
///
/// SSR 合成 pass 用它重算该像素原本加过的 IBL 高光，与合成端共享逐字节同式。
fn ibl_specular_from(
    env: texture_cube<f32>,
    samp: sampler,
    dfg: texture_2d<f32>,
    n: vec3f,
    v: vec3f,
    no_v: f32,
    p_ibl: f32,
    f0: vec3f,
    intensity: f32,
) -> vec3f {
    return ibl_specular(env, samp, dfg, n, v, no_v, f0, p_ibl, IBL_MAX_MIP) * intensity;
}

/// 室内低频高光基底能量倍率（1.0 = 严格遵循各向同性房间 E = π·L 能量守恒）。
const SCGI_INDOOR_SPEC_SCALE: f32 = 1.0;

/// 合成端与透明前向共用的 IBL 漫反射 + 高光项载体（附带 DFG 菲涅尔积分 `f_env = F0·A + B` 供室内高光复用）。
struct IblTerms {
    diffuse: vec3f,
    specular: vec3f,
    irradiance: vec3f,
    f_env: vec3f,
}

/// Lagarde 局部微表面与屏幕空间高光遮蔽：仅刻画近景缝隙与接触遮挡，与宏观天空可见度解耦。
fn ibl_local_specular_occlusion(
    no_v: f32,
    perceptual_roughness: f32,
    occlusion: f32,
    ssao: f32,
) -> f32 {
    let ao_local = mix(1.0, min(occlusion, ssao), 0.6);
    let p_rough = clamp(perceptual_roughness, 0.04, 1.0);
    return clamp(
        pow(no_v + ao_local, exp2(-16.0 * p_rough - 1.0)) - 1.0 + ao_local,
        0.0,
        1.0,
    );
}

/// 基于本地 SCGI 辐照度推导的低频室内高光基底（`indoor_weight` 为压低室外天空后的补权重）。
fn scgi_indoor_specular(
    irr_raw: vec3f,
    gi_intensity: f32,
    f_env: vec3f,
    indoor_weight: f32,
) -> vec3f {
    return (irr_raw * gi_intensity * Fd_Lambert()) * f_env * (SCGI_INDOOR_SPEC_SCALE * indoor_weight);
}

/// 组合环境漫反射（已投影辐照度 `irradiance` × Lambert `1/π` × 强度）与 split-sum 高光项，
/// 供不透明合成（`gbuffer_composite.wgsl`）与透明前向（`transparent_forward.wgsl`）共享。
fn ibl_compose_terms(
    diffuse_color: vec3f,
    f0: vec3f,
    n: vec3f,
    v: vec3f,
    no_v: f32,
    p_ibl: f32,
    irradiance: vec3f,
    intensity: f32,
    env: texture_cube<f32>,
    samp: sampler,
    dfg: texture_2d<f32>,
) -> IblTerms {
    let phys_irradiance = irradiance * intensity;
    let pre = ibl_prefiltered(env, samp, reflect(-v, n), p_ibl, IBL_MAX_MIP);
    let ab = ibl_dfg(dfg, samp, no_v, p_ibl);
    let f_env = f0 * ab.x + vec3f(ab.y);
    return IblTerms(
        diffuse_color * Fd_Lambert() * phys_irradiance,
        pre * f_env * intensity,
        phys_irradiance,
        f_env,
    );
}
