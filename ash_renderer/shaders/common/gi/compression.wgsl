// 1/4 屏幕目标全彩 L1 编解码与几何引导权重公共片段。
//
// 已折基常数的系数满足 |L1| <= 2 L0（非负辐亮度投影后 A1·Y1²/(A0·Y0²)=2）。
// 每轴三通道按 L0 归一化后比值落于 [-2, 2]，编码 e = ratio/4 + 128/255 存入 3×RGBA8_UNORM；
// 使用精确可表示码点 128/255 作零点，消除 0.5 量化偏置在时域 IIR 环中的正向漂移。
// #import core/math
// #import gi/cell

const L1_ENCODE_SCALE: f32 = 0.25;
// 8-bit UNORM 精确可表示零点（128/255），保证零方向编解码往返零误差。
const L1_ZERO_CODE: f32 = 128.0 / 255.0;

// 将法线安全归一化并翻转到面向相机侧，阻断零法线退化产生 NaN。
fn scgi_face_normal(n: vec3f, p: vec3f, camera: vec3f) -> vec3f {
    return face_forward(safe_normalize(n, vec3f(0.0, 1.0, 0.0)), camera - p);
}

// 几何引导使用深度差分平面法线，避免法线贴图高频微凹凸破坏切平面连续性。
fn scgi_stable_guide_normal(
    depths: texture_2d<f32>, pixel: vec2i, full: vec2u, p: vec3f, depth: f32,
    fallback: vec3f, inv_view_proj: mat4x4f, camera: vec3f,
) -> vec3f {
    let last = vec2i(full) - vec2i(1);
    let uv = (vec2f(pixel) + vec2f(0.5)) / vec2f(full);
    let texel = vec2f(1.0) / vec2f(full);
    let n = flat_normal(
        p, uv, texel, depth,
        textureLoad(depths, clamp(pixel + vec2i(-1, 0), vec2i(0), last), 0).r,
        textureLoad(depths, clamp(pixel + vec2i(1, 0), vec2i(0), last), 0).r,
        textureLoad(depths, clamp(pixel + vec2i(0, 1), vec2i(0), last), 0).r,
        textureLoad(depths, clamp(pixel + vec2i(0, -1), vec2i(0), last), 0).r,
        inv_view_proj, camera,
    );
    if (dot(n, n) < 1e-8) {
        return scgi_face_normal(fallback, p, camera);
    }
    return n;
}

// 按真实世界位置到两侧切平面的距离拒绝跨层样本（高斯平方停边权，对齐 Unity 双边核）。
fn scgi_geometry_weight_scaled(p: vec3f, n: vec3f, q: vec3f, m: vec3f, inv_scale: f32) -> f32 {
    let nd = clamp(dot(n, m), 0.0, 1.0);
    let nd2 = nd * nd;
    let nd4 = nd2 * nd2;
    let normal_weight = nd4 * nd4;
    let delta = q - p;
    let plane_distance = max(abs(dot(delta, n)), abs(dot(delta, m)));
    let d_norm = plane_distance * inv_scale;
    return normal_weight * exp(-0.6931472 * d_norm * d_norm);
}

// 全分辨率双边上采样专用权重：线性法线权重（nd^1）消除圆柱/拱门等曲面 4×4 台阶，
// 同时保留高斯平方切平面距离停边权防跨墙漏光。
fn scgi_upsample_weight_scaled(p: vec3f, n: vec3f, q: vec3f, m: vec3f, inv_scale: f32) -> f32 {
    let normal_weight = clamp(dot(n, m), 0.0, 1.0);
    let delta = q - p;
    let plane_distance = max(abs(dot(delta, n)), abs(dot(delta, m)));
    let d_norm = plane_distance * inv_scale;
    return normal_weight * exp(-0.6931472 * d_norm * d_norm);
}

// L0 判零门限：比它小的通道按"没有方向性"编码（避免除零放大噪声）。
const L1_ZERO_EPSILON: f32 = 1e-6;

// 全彩 RGB L1 编解码（3×RGBA8_UNORM）：每轴独立保留 R/G/B 三通道方向色度比值（[-2, 2] → [0, 1]）。
fn l1_encode_rgb(l1_axis: vec3f, l0: vec3f) -> vec3f {
    let safe_l0 = max(l0, vec3f(L1_ZERO_EPSILON));
    let valid = vec3f(
        select(0.0, 1.0, l0.r > L1_ZERO_EPSILON),
        select(0.0, 1.0, l0.g > L1_ZERO_EPSILON),
        select(0.0, 1.0, l0.b > L1_ZERO_EPSILON),
    );
    let ratio = (l1_axis / safe_l0) * valid;
    return clamp(ratio * L1_ENCODE_SCALE + vec3f(L1_ZERO_CODE), vec3f(0.0), vec3f(1.0));
}

fn l1_decode_rgb(encoded: vec3f, l0: vec3f) -> vec3f {
    return l0 * ((encoded - vec3f(L1_ZERO_CODE)) / L1_ENCODE_SCALE);
}

// SH 求值已折基常数和余弦卷积；反射 BRDF 的 albedo/π 仍由最终着色端另乘。
// 低阶 SH 在偏离采样半球时可产生负瓣，物理辐照度必须非负；保留有符号系数，求值后裁负。
fn scgi_evaluate(l0: vec3f, l1x: vec3f, l1y: vec3f, l1z: vec3f, n: vec3f) -> vec3f {
    return max(l0 + l1x * n.x + l1y * n.y + l1z * n.z, vec3f(0.0));
}
