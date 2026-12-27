// present tonemap（全屏）：HDR 中间目标 + Bloom 叠加 → 色调映射 → LDR SRGB 目标
//（再交给 SMAA）。shader 输出线性值，硬件 ROP 写 LDR SRGB 时编码、SMAA 采样时解码回线性，
// 最后写 swapchain 的 SRGB view 时编码一次，避免 8-bit 线性 UNORM 的暗部量化断层。
//
// 曲线（bloom_params.curve，BRP bloom_set 可切）：
// curve=0 Narkowicz 2015 逐通道拟合（对照用）；
// curve=1 完整 ACES（编译期合并矩阵直进直出 linear sRGB，内部走 AP0/AP1）。
// gain = 亮度增益（tonemap 前 AP1 颜色乘它；1.0 = 纯 ACES，1.667 = ACES_LEGACY 观感），
// 与曝光锚点（`common/lighting/brdf.wgsl` 的 EXPOSURE）独立调节。
//
// 接口：set0 = 帧 UBO（读 mode）；set1 = G-buffer 采样集（b2 hdr）；set2 =
// bloom 参数集（b0 up0 / b1 闲置 / b2 采样器 / b3 参数 UBO）；set3 = 自动曝光的
// 适应状态（b0 storage：x = 适应后的 log2 亮度，y = 全帧曝光倍数）；set4 = 显示域
// 校色参数（默认关时整段旁路）。
// 曝光是独立模块（`post/exposure.wgsl`），手动模式下倍数恒 1。
// 调试显示模式（mode != 0）时 HDR 为直出可视化，跳过 bloom 与色调映射。
// #import core/color_space
// #import core/frame
// #import core/fullscreen
// #import post/tonemap_shared

// 显示域校色参数 UBO（96B，std140；字段序与 `ash_render_base::post::config::color_grading` 一致）。
struct ColorGradingParams {
    active_mix: f32,
    strength: f32,
    contrast: f32,
    pivot: f32,
    saturation: f32,
    // 曝光偏移 EV：乘在 tonemap_input_color 的曝光倍数上（曲线前线性域）。
    ev_log2: f32,
    // Lift/Gamma/Gain 是否非中性：0 时跳过幂函数。
    lgg_active: f32,
    pad: f32,
    lift: vec4f,
    gamma: vec4f,
    gain: vec4f,
    wb_gain: vec4f,
}

// 保 0/1 端点的对称幂次对比度（在 pivot 处 C1 连续且斜率恒等于 contrast）。
fn contrast_scurve(c_in: vec3f, pivot: f32, contrast: f32) -> vec3f {
    let x = clamp(c_in, vec3f(0.0), vec3f(1.0));
    let p = clamp(pivot, 1e-4, 1.0 - 1e-4);
    let q = 1.0 - p;
    let k = vec3f(max(contrast, 1e-4));
    let lo = p * pow(max(x / p, vec3f(1e-7)), k);
    let hi = vec3f(1.0) - q * pow(max((vec3f(1.0) - x) / q, vec3f(1e-7)), k);
    let curved = select(hi, lo, x <= vec3f(p));
    return select(curved, x, (x <= vec3f(0.0)) | (x >= vec3f(1.0)));
}

// 显示域校色：对比 → 饱和 → Lift/Gamma/Gain（白平衡已前置至色调映射前线性域）；全中性时整段旁路。
fn apply_color_grading(px: vec3f, g: ColorGradingParams) -> vec3f {
    if (g.active_mix <= 0.5) {
        return px;
    }
    let has_contrast = abs(g.contrast - 1.0) > 1e-6;
    let has_saturation = abs(g.saturation - 1.0) > 1e-6;
    let has_lgg = g.lgg_active > 0.5;
    if (!has_contrast && !has_saturation && !has_lgg) {
        return px;
    }
    var c = srgb_encode(clamp(px, vec3f(0.0), vec3f(1.0)));
    if (has_contrast) {
        c = contrast_scurve(c, g.pivot, g.contrast);
    }
    if (has_saturation) {
        let y = luma_rec709(c);
        c = vec3f(y) + (c - vec3f(y)) * g.saturation;
    }
    if (has_lgg) {
        let base = max(c * g.gain.rgb + g.lift.rgb, vec3f(0.0));
        let inv_gamma = 1.0 / max(g.gamma.rgb, vec3f(1e-4));
        c = pow(base, inv_gamma);
    }
    c = clamp(c, vec3f(0.0), vec3f(1.0));
    let s = clamp(g.strength, 0.0, 1.0);
    var graded = srgb_decode(c);
    if (s >= 1.0) {
        return graded;
    }
    graded = mix(px, graded, s);
    return graded;
}

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(2) var hdr_tex: texture_2d<f32>;
@group(1) @binding(4) var blit_sampler: sampler;
@group(2) @binding(0) var bloom_tex: texture_2d<f32>;
@group(2) @binding(2) var bloom_sampler: sampler;
@group(2) @binding(3) var<uniform> bloom_params: BloomParams;
@group(3) @binding(0) var<storage, read> exposure_state: array<vec4f>;
@group(4) @binding(0) var<uniform> grade: ColorGradingParams;

// Narkowicz ACES 拟合（线性进出）
fn aces_narkowicz(x: vec3f) -> vec3f {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3f(0.0), vec3f(1.0));
}

// —— 完整 ACES（直进直出 linear sRGB，编译期合并色域变换矩阵）————————————

const RAD_TO_DEG: f32 = 57.29577951308232;

// 色域基底矩阵（列主序，每行一列）；下方两个合成矩阵由它们编译期相乘得出。
const XYZ_TO_SRGB: mat3x3f = mat3x3f(
    3.2404542, -0.9692660, 0.0556434,
    -1.5371385, 1.8760108, -0.2040259,
    -0.4985314, 0.0415560, 1.0572252,
);
const SRGB_TO_XYZ: mat3x3f = mat3x3f(
    0.4124560, 0.2126730, 0.0193339,
    0.3575760, 0.7151520, 0.1191920,
    0.1804380, 0.0721750, 0.9503040,
);
const AP1_TO_AP0: mat3x3f = mat3x3f(
    0.6954522414, 0.0447945634, -0.0055258826,
    0.1406786965, 0.8596711185, 0.0040252103,
    0.1638690622, 0.0955343182, 1.0015006723,
);
const AP0_TO_AP1: mat3x3f = mat3x3f(
    1.4514393161, -0.0765537734, 0.0083161484,
    -0.2365107469, 1.1762296998, -0.0060324498,
    -0.2149285693, -0.0996759264, 0.9977163014,
);
const AP1_TO_XYZ: mat3x3f = mat3x3f(
    0.6624541811, 0.2722287168, -0.0055746495,
    0.1340042065, 0.6740817658, 0.0040607335,
    0.1561876870, 0.0536895174, 1.0103391003,
);
const XYZ_TO_AP1: mat3x3f = mat3x3f(
    1.6410233797, -0.6636628587, 0.0117218943,
    -0.3248032942, 1.6153315917, -0.0082844420,
    -0.2364246952, 0.0167563477, 0.9883948585,
);
const SRGB_TO_AP0: mat3x3f = AP1_TO_AP0 * XYZ_TO_AP1 * SRGB_TO_XYZ;
const AP1_TO_SRGB: mat3x3f = XYZ_TO_SRGB * AP1_TO_XYZ;
const LUMINANCE_AP1: vec3f = vec3f(0.272229, 0.674082, 0.0536895);

fn rgb_2_saturation(rgb: vec3f) -> f32 {
    let mi = min(min(rgb.r, rgb.g), rgb.b);
    let ma = max(max(rgb.r, rgb.g), rgb.b);
    return (max(ma, 1e-5) - max(mi, 1e-5)) / max(ma, 1e-2);
}

fn rgb_2_yc(rgb: vec3f) -> f32 {
    // YC = Y + K·Chroma 的亮度代理，ycRadiusWeight=1.75（RGB 111 → YC 1）
    let ycRadiusWeight = 1.75;
    let chroma = sqrt(max(rgb.b * (rgb.b - rgb.g) + rgb.g * (rgb.g - rgb.r) + rgb.r * (rgb.r - rgb.b), 0.0));
    return (rgb.b + rgb.g + rgb.r + ycRadiusWeight * chroma) / 3.0;
}

fn sigmoid_shaper(x: f32) -> f32 {
    // 值域 0..1、覆盖 -2..+2 的 sigmoid
    let t = max(1.0 - abs(x / 2.0), 0.0);
    let y = 1.0 + sign(x) * (1.0 - t * t);
    return y / 2.0;
}

fn glow_fwd(ycIn: f32, glowGainIn: f32, glowMid: f32) -> f32 {
    if (ycIn <= 2.0 / 3.0 * glowMid) {
        return glowGainIn;
    } else if (ycIn >= 2.0 * glowMid) {
        return 0.0;
    }
    return glowGainIn * (glowMid / ycIn - 1.0 / 2.0);
}

fn rgb_2_hue(rgb: vec3f) -> f32 {
    // 几何色相角（度）；中性色无色相，返回 0
    var hue = 0.0;
    if (!(rgb.x == rgb.y && rgb.y == rgb.z)) {
        hue = RAD_TO_DEG * atan2(sqrt(3.0) * (rgb.y - rgb.z), 2.0 * rgb.x - rgb.y - rgb.z);
        if (hue < 0.0) {
            hue = hue + 360.0;
        }
    }
    return hue;
}

fn center_hue(hue: f32, centerH: f32) -> f32 {
    var hueCentered = hue - centerH;
    if (hueCentered < -180.0) {
        hueCentered = hueCentered + 360.0;
    } else if (hueCentered > 180.0) {
        hueCentered = hueCentered - 360.0;
    }
    return hueCentered;
}

fn darkSurround_to_dimSurround(linearCV: vec3f) -> vec3f {
    let DIM_SURROUND_GAMMA = 0.9811;
    let XYZ = AP1_TO_XYZ * linearCV;
    let sum = XYZ.x + XYZ.y + XYZ.z;
    // XYZ_to_xyY：xy 分量归一，Y 原样（分母下限 1e-5）
    var xyY = vec3f(XYZ.xy / max(sum, 1e-5), XYZ.y);
    xyY.z = clamp(xyY.z, 0.0, 65504.0);
    // 避开纯黑像素上 pow(0.0, y) 退化路径。
    xyY.z = select(0.0, pow(max(xyY.z, 1e-7), DIM_SURROUND_GAMMA), xyY.z > 0.0);
    // xyY_to_XYZ
    let a = xyY.z / max(xyY.y, 1e-5);
    let XYZ2 = vec3f(xyY.x * a, xyY.z, (1.0 - xyY.x - xyY.y) * a);
    return XYZ_TO_AP1 * XYZ2;
}

fn ACES(color: vec3f, brightness: f32) -> vec3f {
    // Glow 模块常量
    let RRT_GLOW_GAIN = 0.05;
    let RRT_GLOW_MID = 0.08;
    // 红色修正常量
    let RRT_RED_SCALE = 0.82;
    let RRT_RED_PIVOT = 0.03;
    let RRT_RED_HUE = 0.0;
    let RRT_RED_WIDTH = 135.0;
    // 受控去饱和常量
    let RRT_SAT_FACTOR = 0.96;
    let ODT_SAT_FACTOR = 0.93;

    // 色域进：线性 sRGB → AP0（编译期合并矩阵，省掉逐像素中转 Rec.2020 的矩阵乘）
    var ap0 = SRGB_TO_AP0 * color;

    // Glow 模块：按饱和度加低强度光晕
    let saturation = rgb_2_saturation(ap0);
    let ycIn = rgb_2_yc(ap0);
    let s = sigmoid_shaper((saturation - 0.4) / 0.2);
    let addedGlow = 1.0 + glow_fwd(ycIn, RRT_GLOW_GAIN * s, RRT_GLOW_MID);
    ap0 = ap0 * addedGlow;

    // 红色修正：保护红色相不被压脏
    let hue = rgb_2_hue(ap0);
    let centeredHue = center_hue(hue, RRT_RED_HUE);
    var hueWeight = smoothstep(0.0, 1.0, 1.0 - abs(2.0 * centeredHue / RRT_RED_WIDTH));
    hueWeight = hueWeight * hueWeight;

    ap0.r = ap0.r + hueWeight * saturation * (RRT_RED_PIVOT - ap0.r) * (1.0 - RRT_RED_SCALE);

    // AP0 → AP1（RGB rendering space），clamp 到 half 上界
    let ap1 = clamp(AP0_TO_AP1 * ap0, vec3f(0.0), vec3f(65504.0));

    // 一级受控去饱和
    var ap1d = mix(vec3f(dot(ap1, LUMINANCE_AP1)), ap1, RRT_SAT_FACTOR);

    // 亮度增益（1.0 = 纯 ACES / 1.667 = ACES_LEGACY 观感）
    ap1d = ap1d * brightness;

    // RRT+ODT 有理函数拟合（Stephen Hill）
    let a = 2.785085;
    let b = 0.107772;
    let c = 2.936045;
    let d = 0.887122;
    let e = 0.806889;
    let rgbPost = (ap1d * (a * ap1d + b)) / (ap1d * (c * ap1d + d) + e);

    // 暗包围补偿（dim surround）
    var linearCV = darkSurround_to_dimSurround(rgbPost);

    // 二级受控去饱和
    linearCV = mix(vec3f(dot(linearCV, LUMINANCE_AP1)), linearCV, ODT_SAT_FACTOR);

    // 色域出：AP1 → 线性 sRGB（编译期合并矩阵）
    return AP1_TO_SRGB * linearCV;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let hdr = sanitize_hdr(textureSampleLevel(hdr_tex, blit_sampler, in.uv, 0.0).rgb);
    if (frame.mode != 0u || bloom_params.tonemap < 0.5) {
        // 调试显示或 tonemap 关：HDR 原样输出
        return vec4f(hdr, 1.0);
    }
    var bloom = vec3f(0.0);
    if (bloom_params.enabled > 0.5) {
        // 只取采样值：乘强度、加 hdr 的次序由 tonemap_shared 统一
        bloom = sanitize_hdr(textureSampleLevel(bloom_tex, bloom_sampler, in.uv, 0.0).rgb);
    }
    // 曝光偏移 EV 只在校色开启时生效（关时恒 0，exp2(0)=1 逐位恒等）
    let ev = select(0.0, grade.ev_log2, grade.active_mix > 0.5);
    // 自动曝光倍数 + Bloom 叠加 + EV 走公共片段，并与 color_scope B 域同式；再次清洗防极端 EV 溢出。
    var color = sanitize_hdr(tonemap_input_color(
        hdr,
        bloom,
        bloom_params,
        exposure_scale_of(exposure_state[0]),
        ev,
    ));
    // 白平衡在色调映射前的线性 HDR 域施加，避免 ACES 压缩后再调色温造成色相漂移与暗部洗灰。
    if (grade.active_mix > 0.5) {
        let wb = mix(vec3f(1.0), grade.wb_gain.rgb, clamp(grade.strength, 0.0, 1.0));
        color = sanitize_hdr(color * wb);
    }
    var mapped: vec3f;
    if (bloom_params.curve < 0.5) {
        mapped = aces_narkowicz(color);
    } else {
        mapped = ACES(color, bloom_params.gain);
    }
    // 校色强度：1.0（默认）时原样返回 mapped，避免 mix 末位舍入偏差
    let tonemapped = apply_tonemap_strength(color, mapped, bloom_params);
    // 显示域校色：默认/全中性时 apply_color_grading 整段旁路原样返回
    return vec4f(apply_color_grading(tonemapped, grade), 1.0);
}
