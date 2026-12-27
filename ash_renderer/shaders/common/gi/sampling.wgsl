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

// Kronecker 2D 采样器状态（支持独立 2D Cranley-Patterson 相位平移与空间蓝噪声锁定下标）。
struct GiR2 {
    // 偶数维与奇数维独立的 32 位定点数 Cranley-Patterson 相位平移。
    cp_x: u32,
    cp_y: u32,
    // 样本下标（模 2^20）。
    index: u32,
}

// 通用初始化：白噪声哈希去相关（供光源/自发光列表等无需空间反相的场景复用）。
fn gi_r2_init(seed: u32, start_index: u32) -> GiR2 {
    var s: GiR2;
    s.cp_x = seed;
    s.cp_y = low_bias_hash_32(seed ^ 0x9E3779B9u);
    s.index = (start_index + seed) % GI_R2_PERIOD;
    return s;
}

// 空间蓝噪声初始化：相邻体素以同一步进下标并行推进，仅通过 2D 蓝噪声相位平移实现误差高频反相。
fn gi_r2_init_spatial(cp_phase: vec2u, start_index: u32) -> GiR2 {
    var s: GiR2;
    s.cp_x = cp_phase.x;
    s.cp_y = cp_phase.y;
    s.index = start_index % GI_R2_PERIOD;
    return s;
}

// 8×8×8 3D 蓝噪声空间相位：按体素存储坐标逐位交错奇偶校验使正交/对角邻格相位反相，
// 同 (cascade, bucket) 共用固定平移保持共面反相不变式，低 23 位微抖打破远距周期重复。
fn gi_spatial_blue_noise_phase(
    sx: u32,
    sy: u32,
    sz: u32,
    cascade: u32,
    bucket: u32,
    cell: u32,
) -> vec2u {
    var bx = 0u;
    var by = 0u;
    for (var b = 0u; b < 3u; b = b + 1u) {
        let x = (sx >> b) & 1u;
        let y = (sy >> b) & 1u;
        let z = (sz >> b) & 1u;
        let p = x ^ y ^ z;
        let shift = 29u - b * 3u;
        bx = bx | (((p << 2u) | (x << 1u) | z) << shift);
        by = by | (((p << 2u) | (y << 1u) | x) << shift);
    }
    let cb_shift_x = low_bias_hash_32(cascade * 31u + bucket * 0x9E3779B9u + 0x243F6A88u);
    let cb_shift_y = low_bias_hash_32(cascade * 53u + bucket * 0x85EBCA6Bu + 0xB7E15162u);
    let fine = low_bias_hash_32(cell);
    let fine_x = fine & 0x007FFFFFu;
    let fine_y = low_bias_hash_32(fine ^ 0xA5A5A5A5u) & 0x007FFFFFu;
    return vec2u(bx + cb_shift_x + fine_x, by + cb_shift_y + fine_y);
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
    let base_cp = select(s.cp_x, s.cp_y, (dimension & 1u) != 0u);
    let rot = base_cp + 3646589397u * (dimension / 2u);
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

const GI_CALM_HYSTERESIS: f32 = 0.988;

// 按最细级体素边长与距相机距离自适应计算毫米级射线起点法线抬升（CPU 镜像见 gi/config/volume.rs）：
// - 下限 1 mm、上限 10 mm，贴合 reverse-Z 深度精度同时彻底避免穿透薄墙漏光。
fn gi_ray_origin_offset(voxel_min: f32, cam_dist: f32) -> f32 {
    return min(max(0.001, voxel_min * 0.002 + cam_dist * 0.0005), 0.01);
}

// 半球主射线最小前进距离（0.5 mm），配合背面剔除与毫米级法线抬升防止薄墙漏光与贴面自交。
const GI_RAY_TMIN: f32 = 0.0005;

struct HitRadiance {
    total: vec3f,
    sun_luma: f32,
    valid: bool,
};

struct NeeSample {
    radiance: vec3f,
    direction: vec3f,
    cos_n: f32,
    pdf_nee: f32,
};

// 单层亮度标量时域混合（Welford 相对方差局部自适应 + 密闭室内保护）：
// - 样本累积期（old < update_max）采用精确均值平滑爬坡；
// - 剧烈跳变期（strong_boost_w > 0）切向 fast_hysteresis 实现快速收敛；
// - 温和变化期（patch_global_drive > 0）保持高滞后，仅当局部真实漂移超出常规方差时温和加速；
// - 高显著性局部真实漂移（high_sig_drift > 0）独立于全局计时器放行，避免动态遮挡/流送新墙滞留拖尾；
// - RGB 三通道共享同一标量权重，消除逐通道步调错位造成的偏色。
fn filter_temporally_variance_guided(
    short_hysteresis: f32,
    new_sample_count: u32,
    old_sample_count: u32,
    new_estimate: GiRgbl1,
    old_estimate: GiRgbl1,
    update_max: u32,
    strong_boost_w: f32,
    patch_global_drive: f32,
    local_change: f32,
    high_sig_drift: f32,
) -> GiRgbl1 {
    let fast_hysteresis = clamp(short_hysteresis - 0.35, 0.30, 0.55);
    let gentle_hyst = mix(GI_CALM_HYSTERESIS, 0.90, patch_global_drive);
    let local_drive = max(local_change * saturate(patch_global_drive * 3.0), high_sig_drift);
    let local_hyst = mix(gentle_hyst, 0.78, local_drive);
    var update_weight = mix(local_hyst, fast_hysteresis, strong_boost_w);
    if (old_sample_count < update_max) {
        let ramp = f32(old_sample_count) / f32(old_sample_count + new_sample_count);
        update_weight = min(update_weight, ramp);
    }
    return gi_rgbl1_lerp(new_estimate, old_estimate, vec3f(update_weight));
}
