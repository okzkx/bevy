// 显示域校色（11.9.1）：白平衡 → 对比 → 饱和 → Lift/Gamma/Gain。
//
// 入口在 present_tonemap.wgsl 的 fs_main 尾部（曲线之后、写 LDR 之前）；CPU 侧的
// 逐行镜像在 src/render/passes/post/color_grading.rs 的 `grade_display`，改这里必须
// 同步改那边（单测比对方向/恒等/支点，见同文件 tests）。
//
// 域说明：swapchain 是 UNORM 底板 + SRGB view，写出的线性值由 ROP 编码一次；
// 因此这里先把曲线输出编码到 sRGB 显示域再校色，最后解码回线性写 LDR。这样
// "对比 pivot=0.5" 就是用户直觉里的中灰（线性域 0.5 会把暗部压死）。
//
// `active <= 0.5` 时整段旁路并原样返回输入——默认关（或全中性参数）必须与立案基线
// 逐位一致（判定线①）。`strength >= 1`（默认）直接返回全量结果，不经过 mix。
//
// 参数 UBO（96B，std140）：8 个 f32 头 + 4 个 vec4f。字段序即
// `ColorGradingParamsData::pack_color_grading_params` 的写出序。

struct ColorGradingParams {
    active_mix: f32,
    strength: f32,
    contrast: f32,
    pivot: f32,
    saturation: f32,
    // 曝光偏移 EV：乘在 tonemap_input_color 的曝光倍数上（曲线前的线性域）
    ev_log2: f32,
    // Lift/Gamma/Gain 是否非中性：0 时跳过幂函数，避免 pow(x,1) 的末位噪声
    lgg_active: f32,
    pad: f32,
    lift: vec4f,
    gamma: vec4f,
    gain: vec4f,
    wb_gain: vec4f,
}

// Rec.709 亮度权重（与 Rust 侧 LUMA_W 同值）
const GRADING_LUMA: vec3f = vec3f(0.2126, 0.7152, 0.0722);

// IEC 61966-2-1 sRGB 编码/解码（与硬件 view 编码一致的分段函数）。
fn grading_srgb_encode(linear: vec3f) -> vec3f {
    let lo = linear * 12.92;
    let hi = 1.055 * pow(max(linear, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(hi, lo, linear <= vec3f(0.0031308));
}

fn grading_srgb_decode(encoded: vec3f) -> vec3f {
    let lo = encoded / 12.92;
    let hi = pow(max((encoded + vec3f(0.055)) / 1.055, vec3f(0.0)), vec3f(2.4));
    return select(hi, lo, encoded <= vec3f(0.04045));
}

fn apply_color_grading(px: vec3f, g: ColorGradingParams) -> vec3f {
    if (g.active_mix <= 0.5) {
        return px;
    }
    // 0) 曲线输出（线性显示值）→ sRGB 显示域；后面全部在显示域操作
    var c = grading_srgb_encode(clamp(px, vec3f(0.0), vec3f(1.0)));
    // 1) 白平衡（sRGB 域逐通道相对增益，亮度已由 CPU 归一）
    c = c * g.wb_gain.rgb;
    // 2) 对比（绕 pivot=0.5 的显示中灰）
    if (abs(g.contrast - 1.0) > 1e-6) {
        c = (c - vec3f(g.pivot)) * g.contrast + vec3f(g.pivot);
    }
    // 3) 饱和（绕亮度）
    if (abs(g.saturation - 1.0) > 1e-6) {
        let y = dot(c, GRADING_LUMA);
        c = vec3f(y) + (c - vec3f(y)) * g.saturation;
    }
    // 4) Lift / Gamma / Gain（负值先钳 0 再取幂）
    if (g.lgg_active > 0.5) {
        let base = max(c * g.gain.rgb + g.lift.rgb, vec3f(0.0));
        let inv_gamma = 1.0 / max(g.gamma.rgb, vec3f(1e-4));
        c = pow(base, inv_gamma);
    }
    c = clamp(c, vec3f(0.0), vec3f(1.0));
    // 5) 强度混合（1 = 全额；0 等价于关）；混合目标为原始线性输入
    let s = clamp(g.strength, 0.0, 1.0);
    var graded = grading_srgb_decode(c);
    if (s >= 1.0) {
        return graded;
    }
    graded = mix(px, graded, s);
    return graded;
}
