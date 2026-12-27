// 表面缓存采样基座与 RGBL1 投影公共片段：逐 patch Kronecker 2D 低差异序列、
// low-bias hash、均匀半球采样、MIS 平衡启发式与标准 Ramamoorthi 辐照度 SH 投影。
// 只放纯函数与常量，不声明任何 @group/@binding。
//
// 系数口径：投影后写进 `PatchIrradiance` 的系数已折余弦卷积与 Y 基常数
// （A0·Y00² = 0.25、A1·Y1² = 0.50），求值式 `E(n) = max(l0 + l1·n, 0)`，
// 与 GlobalProbe 16 桶及压缩编码 [-2, 2] 全仓统一，消费端仅另乘 `albedo/π`。
// #import core/math

// 标准 Ramamoorthi 辐照度 SH 投影系数（A0·Y00² = 0.25，A1·Y1² = 0.50）：
// - 均匀半球采样 pdf = 1/(2π) 乘被积核得 L0 权 0.5π、L1 权 π，零地平线 1/cos 爆炸；
// - 常量天空 L=1 下 E[l0] = 0.5π、E[l1] = 0.5π·n，E(n) = πL 严格能量守恒；
// - NEE 显式光源与半球路共用同一被积核（L0 权 0.25、L1 权 0.50），保证 MIS 无偏。
const GI_SH_L0_NEE: f32 = 0.25;
const GI_SH_L1_NEE: f32 = 0.50;
const GI_SH_L0_HEMI: f32 = 0.5 * PI;
const GI_SH_L1_HEMI: f32 = PI;
// Kronecker 序列下标周期：超过后浮点精度下降。
const GI_R2_PERIOD: u32 = 1048576u;
// 浮点 1 − ε（1 − 2⁻²⁴）。
const GI_ONE_MINUS_EPSILON: f32 = 0.99999994;

// 32 位 low-bias hash（Skeeto lowbias32）。
fn low_bias_hash_32(value: u32) -> u32 {
    var x = value;
    x = x ^ (x >> 16u);
    x = x * 0x21F0AAADu;
    x = x ^ (x >> 15u);
    x = x * 0xD35A2D97u;
    x = x ^ (x >> 15u);
    return x;
}

// u32 → [0, 1) 浮点：乘 2⁻³² 并夹到 1 − ε。
fn gi_uint_to_float01(x: u32) -> f32 {
    return min(f32(x) * 2.3283064365386963e-10, GI_ONE_MINUS_EPSILON);
}

// Kronecker 2D 采样器状态（`QrngKronecker2D` 的两个字段）。
struct GiR2 {
    // Cranley-Patterson 旋转种子（= patch 哈希）。
    cp_seed: u32,
    // 已按种子平移过的样本下标（模 2^20）。
    index: u32,
}

// 初始化：`startIndex` 是本次估计的样本起点（预热期与稳态期不同，见 estimation.wgsl）。
fn gi_r2_init(seed: u32, start_index: u32) -> GiR2 {
    var s: GiR2;
    s.cp_seed = seed;
    s.index = (start_index + seed) % GI_R2_PERIOD;
    return s;
}

// alpha 表（R2 + K21_2，值已乘 2^32）用 switch 取，避免动态下标索引常量数组。
fn gi_r2_alpha(dimension: u32) -> u32 {
    switch dimension % 4u {
        case 0u: {
            return 3242174889u;
        }
        case 1u: {
            return 2447445414u;
        }
        case 2u: {
            return 3316612456u;
        }
        default: {
            return 1538627358u;
        }
    }
}

// 取一维样本：Kronecker 序列 `cpRot + alpha·index`（u32 回绕即模 1）。
fn gi_r2_float(s: GiR2, dimension: u32) -> f32 {
    let rot = s.cp_seed + 3646589397u * (dimension / 4u);
    return gi_uint_to_float01(rot + gi_r2_alpha(dimension) * s.index);
}

// 取二维样本：dimension 与 dimension+1 两维。
fn gi_r2_sample2(s: GiR2, dimension: u32) -> vec2f {
    return vec2f(gi_r2_float(s, dimension * 2u), gi_r2_float(s, dimension * 2u + 1u));
}

// 步进一个样本（模 2^20）。
fn gi_r2_next(s: ptr<function, GiR2>) {
    let next_index = (*s).index + 1u;
    (*s).index = select(next_index, 0u, next_index >= GI_R2_PERIOD);
}

// 由法线构造正交基（复用 `core/math.wgsl` 无分支正交基）：`basis * local` 即世界方向。
fn gi_tangent_basis(n: vec3f) -> mat3x3f {
    return orthonormal_basis(n);
}

// 均匀半球采样（预置正交基版，循环外算一次 gi_tangent_basis，pdf = 1 / (2π)）。
fn uniform_hemisphere_sample_basis(u: vec2f, basis: mat3x3f) -> vec3f {
    let cos_theta = u.x;
    let sin_theta = sqrt(max(0.0, 1.0 - cos_theta * cos_theta));
    let phi = TWO_PI * u.y;
    let local = vec3f(sin_theta * cos(phi), sin_theta * sin(phi), cos_theta);
    return basis * local;
}

// 均匀半球采样（pdf = 1 / (2π)）。
fn uniform_hemisphere_sample(u: vec2f, n: vec3f) -> vec3f {
    return uniform_hemisphere_sample_basis(u, gi_tangent_basis(n));
}

// 平衡启发式（`PowerHeuristic`）：MIS 的两路概率权重。
fn power_heuristic(f: f32, b: f32) -> f32 {
    let q = f * f + b * b;
    return select((f * f) / q, 0.0, q <= 0.0);
}

// RGBL1 累加器：求值式（已含 Y 基常数），与 `PatchIrradiance` 同序。
struct GiRgbl1 {
    l0: vec3f,
    l1x: vec3f,
    l1y: vec3f,
    l1z: vec3f,
}

fn gi_rgbl1_zero() -> GiRgbl1 {
    var out: GiRgbl1;
    out.l0 = vec3f(0.0);
    out.l1x = vec3f(0.0);
    out.l1y = vec3f(0.0);
    out.l1z = vec3f(0.0);
    return out;
}

// 均匀半球样本投影进标准 Ramamoorthi 辐照度 SH（pdf = 1/(2π) 与核相乘得 L0=0.5π、L1=π）。
fn gi_project_uniform_hemi(acc: ptr<function, GiRgbl1>, radiance: vec3f, direction: vec3f) {
    (*acc).l0 += radiance * GI_SH_L0_HEMI;
    let l1 = radiance * GI_SH_L1_HEMI;
    (*acc).l1x += l1 * direction.x;
    (*acc).l1y += l1 * direction.y;
    (*acc).l1z += l1 * direction.z;
}

// 显式光源/自发光 NEE 样本投影进同一 Ramamoorthi 辐照度 SH（L0=0.25、L1=0.50，保证 MIS 无偏）。
fn gi_project_nee(acc: ptr<function, GiRgbl1>, radiance: vec3f, direction: vec3f) {
    (*acc).l0 += radiance * GI_SH_L0_NEE;
    let l1 = radiance * GI_SH_L1_NEE;
    (*acc).l1x += l1 * direction.x;
    (*acc).l1y += l1 * direction.y;
    (*acc).l1z += l1 * direction.z;
}

// 保色萤火虫上限：抑制单样本极端尖峰并拦截 NaN/+Inf，防止 (+Inf)*(max_peak/+Inf)=NaN 污染缓存。
fn gi_clamp_radiance(c: vec3f, max_peak: f32) -> vec3f {
    if (any(c != c)) {
        return vec3f(0.0);
    }
    let clamped = select(vec3f(1e30), c, c <= vec3f(1e30));
    let clean = max(clamped, vec3f(0.0));
    let peak = max(clean.r, max(clean.g, clean.b));
    if (peak > max_peak) {
        return clean * (max_peak / peak);
    }
    return clean;
}

// acc += other * scale（多路直接光/间接光按各自归一化权重合流）。
fn gi_rgbl1_add_scaled(acc: ptr<function, GiRgbl1>, other: GiRgbl1, scale: f32) {
    (*acc).l0 += other.l0 * scale;
    (*acc).l1x += other.l1x * scale;
    (*acc).l1y += other.l1y * scale;
    (*acc).l1z += other.l1z * scale;
}

fn gi_rgbl1_scale(v: GiRgbl1, scale: f32) -> GiRgbl1 {
    var out: GiRgbl1;
    out.l0 = v.l0 * scale;
    out.l1x = v.l1x * scale;
    out.l1y = v.l1y * scale;
    out.l1z = v.l1z * scale;
    return out;
}

// 逐分量线性插值。
fn gi_rgbl1_lerp(a: GiRgbl1, b: GiRgbl1, s: vec3f) -> GiRgbl1 {
    var out: GiRgbl1;
    out.l0 = mix(a.l0, b.l0, s);
    out.l1x = mix(a.l1x, b.l1x, s);
    out.l1y = mix(a.l1y, b.l1y, s);
    out.l1z = mix(a.l1z, b.l1z, s);
    return out;
}
