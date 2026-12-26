// 公共色彩空间常量、HDR 非有限值清洗与分段 sRGB 编解码（Rec.709 亮度权重 + IEC 61966-2-1）。
// 与宿主侧 `ash_render_base::post::config::auto_wb::LUMA_W` 保持唯一真源对齐。

const LUMA_REC709: vec3f = vec3f(0.2126, 0.7152, 0.0722);
// RGBA16F 有限正值上界：后处理入口统一将 +Inf 钳至该值，阻断 (+Inf)/(+Inf) 产生 NaN。
const HDR_MAX_FINITE: f32 = 65504.0;

fn luma_rec709(rgb: vec3f) -> f32 {
    return dot(rgb, LUMA_REC709);
}

// 清洗 RGBA16F HDR 颜色：负值与 NaN 归零，+Inf 与超半精度上界值钳制到 HDR_MAX_FINITE。
fn sanitize_hdr(c: vec3f) -> vec3f {
    let finite_pos = (c == c) & (c > vec3f(0.0));
    let clamped = select(vec3f(HDR_MAX_FINITE), c, c <= vec3f(HDR_MAX_FINITE));
    return select(vec3f(0.0), clamped, finite_pos);
}

fn srgb_encode(linear: vec3f) -> vec3f {
    let lo = linear * 12.92;
    // select 两侧都会求值，钳住下界避开 pow(0.0, y) 退化路径。
    let hi = 1.055 * pow(max(linear, vec3f(0.0031308)), vec3f(1.0 / 2.4)) - 0.055;
    return select(hi, lo, linear <= vec3f(0.0031308));
}

fn srgb_decode(encoded: vec3f) -> vec3f {
    let lo = encoded / 12.92;
    let hi = pow((max(encoded, vec3f(0.04045)) + vec3f(0.055)) / 1.055, vec3f(2.4));
    return select(hi, lo, encoded <= vec3f(0.04045));
}
