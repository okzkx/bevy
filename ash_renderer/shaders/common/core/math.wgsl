// 通用数学常量与基础防 NaN 工具：全仓着色器唯一真源，不声明任何资源绑定。

const PI: f32 = 3.141592653589793;
const TWO_PI: f32 = 6.283185307179586;
const FOUR_PI: f32 = 12.566370614359172;
const GOLDEN_ANGLE: f32 = 2.399963229728653;

// Interleaved Gradient Noise（Jimenez 2014）：屏幕空间高频蓝噪声近似，范围 [0, 1)。
fn ign_noise(pixel: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2f(0.06711056, 0.00583715))));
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
