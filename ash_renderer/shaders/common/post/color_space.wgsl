// 公共色彩空间常量与分段编解码（Rec.709 亮度权重 + IEC 61966-2-1 sRGB）。
// 与宿主侧 `passes/post/config/auto_wb.rs::LUMA_W` 保持唯一真源对齐。

const LUMA_REC709: vec3f = vec3f(0.2126, 0.7152, 0.0722);

fn luma_rec709(rgb: vec3f) -> f32 {
    return dot(rgb, LUMA_REC709);
}

fn srgb_encode(linear: vec3f) -> vec3f {
    let lo = linear * 12.92;
    // select 两侧都会求值，钳住下界避开 pow(0.0, y) 退化路径
    let hi = 1.055 * pow(max(linear, vec3f(0.0031308)), vec3f(1.0 / 2.4)) - 0.055;
    return select(hi, lo, linear <= vec3f(0.0031308));
}

fn srgb_decode(encoded: vec3f) -> vec3f {
    let lo = encoded / 12.92;
    let hi = pow((max(encoded, vec3f(0.04045)) + vec3f(0.055)) / 1.055, vec3f(2.4));
    return select(hi, lo, encoded <= vec3f(0.04045));
}
