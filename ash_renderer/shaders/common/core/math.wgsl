// 通用数学常量与基础防 NaN 工具：全仓着色器唯一真源，不声明任何资源绑定。

const PI: f32 = 3.141592653589793;
const TWO_PI: f32 = 6.283185307179586;
const FOUR_PI: f32 = 12.566370614359172;
const GOLDEN_ANGLE: f32 = 2.399963229728653;
// 实球谐前两带基函数常数：Y00 = 1/(2√π)，Y1 = √(3/(4π))。
const SH_Y00: f32 = 0.28209479;
const SH_Y1: f32 = 0.48860251;
// SCGI 屏幕 RGBA16F 目标预曝光缩放及逆倍率（覆盖 100,000 lx 户外直光并保 FP16 尾数精度）。
const GI_PRE_EXPOSURE: f32 = 0.01;
const GI_INV_PRE_EXPOSURE: f32 = 100.0;

// Interleaved Gradient Noise（Jimenez 2014）：屏幕空间高频蓝噪声近似，范围 [0, 1)。
fn ign_noise(pixel: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2f(0.06711056, 0.00583715))));
}

// 周期各向同性 8×8 Void-and-Cluster 蓝噪声排列（0..63 无重复）：
// 相比单帧 IGN 彻底消除斜向编织条纹，配合 8×8 宏瓦片 R2 准随机相位平移，在大面积平地上零重复壁纸感。
const BLUE_NOISE_8X8 = array<u32, 64>(
     6u, 51u, 29u, 13u, 25u, 44u, 31u, 38u,
    19u, 34u, 47u,  3u, 62u, 21u,  1u, 54u,
    61u, 26u,  9u, 41u, 17u, 36u, 48u, 12u,
    43u,  5u, 59u, 52u, 32u, 56u,  8u, 28u,
    16u, 37u, 23u, 14u,  4u, 24u, 39u, 55u,
    33u, 50u, 46u, 30u, 60u, 45u, 20u,  2u,
    63u, 10u,  0u, 18u, 35u, 11u, 49u, 27u,
    42u, 22u, 57u, 40u, 53u,  7u, 58u, 15u,
);

fn blue_noise_8x8(pixel: vec2<i32>, offset: vec2<i32>) -> f32 {
    let p = pixel + offset;
    let x = u32(p.x) & 7u;
    let y = u32(p.y) & 7u;
    let base = (f32(BLUE_NOISE_8X8[y * 8u + x]) + 0.5) * (1.0 / 64.0);
    let tile = vec2f(f32(p.x >> 3u), f32(p.y >> 3u));
    let shift = fract(dot(tile, vec2f(0.75487766, 0.56984029)));
    return fract(base + shift);
}

// 归一化兜底：零向量、极小向量或 NaN/Inf 输入返回 fallback，阻断 NaN 向着色与后处理扩散。
fn safe_normalize(v: vec3f, fallback: vec3f) -> vec3f {
    let len2 = dot(v, v);
    let finite = len2 == len2 && len2 < 1e30;
    return select(fallback, v * inverseSqrt(max(len2, 1e-30)), finite && len2 > 1e-20);
}

// 将法线翻转到面向向量 v 的一侧。
fn face_forward(n: vec3f, v: vec3f) -> vec3f {
    return select(n, -n, dot(n, v) < 0.0);
}

// 无分支正交基（Duff 2017）：列向量为 (tangent, bitangent, n)，`basis * local` 将局部方向旋至世界空间。
fn orthonormal_basis(n: vec3f) -> mat3x3f {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3f(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let bt = vec3f(b, s + n.y * n.y * a, -n.y);
    return mat3x3f(t, bt, n);
}
