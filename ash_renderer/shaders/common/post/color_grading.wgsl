// 显示域校色：白平衡 → 对比 → 饱和 → Lift/Gamma/Gain。
//
// 入口在 present_tonemap.wgsl 的 fs_main 尾部（曲线之后、写 LDR 之前）；CPU 侧的
// 逐行镜像在 src/render/passes/post/config/color_grading.rs 测试模块 `grade_display`。
//
// 域说明：swapchain 是 UNORM 底板 + SRGB view，写出的线性值由 ROP 编码一次；
// 因此这里先把曲线输出编码到 sRGB 显示域再校色，最后解码回线性写 LDR。
//
// `active_mix <= 0.5` 时整段旁路并原样返回输入；`strength >= 1`（默认）直接返回全量结果。
//
// 参数 UBO（96B，std140）：8 个 f32 头 + 4 个 vec4f，字段序与 `pack_color_grading_params` 一致。
// #import post/color_space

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

// 保 0/1 端点的对称幂次对比度（在 pivot 处 C1 连续且斜率恒等于 contrast）：
// 坑：线性 `(c - pivot) * contrast + pivot` 在 contrast > 1 时把暗端硬减 `(contrast - 1) * pivot`，
// 会将低灰阶整片截死为 0；幂次曲线对任意 (0, 1) 内输入严格保正、不吞暗部细节，端点早退避开 pow(0, k)。
fn contrast_scurve_channel(x_in: f32, pivot: f32, contrast: f32) -> f32 {
    let x = clamp(x_in, 0.0, 1.0);
    if (x <= 0.0 || x >= 1.0) {
        return x;
    }
    let p = clamp(pivot, 1e-4, 1.0 - 1e-4);
    let k = max(contrast, 1e-4);
    if (x <= p) {
        return p * pow(x / p, k);
    }
    return 1.0 - (1.0 - p) * pow((1.0 - x) / (1.0 - p), k);
}

fn apply_color_grading(px: vec3f, g: ColorGradingParams) -> vec3f {
    if (g.active_mix <= 0.5) {
        return px;
    }
    // 0) 曲线输出（线性显示值）→ sRGB 显示域；后面全部在显示域操作
    var c = srgb_encode(clamp(px, vec3f(0.0), vec3f(1.0)));
    // 1) 白平衡（sRGB 域逐通道相对增益，亮度已由 CPU 归一）
    c = c * g.wb_gain.rgb;
    // 2) 对比（绕 pivot 的保端点对称 S 曲线，不硬截暗部）
    if (abs(g.contrast - 1.0) > 1e-6) {
        c = vec3f(
            contrast_scurve_channel(c.x, g.pivot, g.contrast),
            contrast_scurve_channel(c.y, g.pivot, g.contrast),
            contrast_scurve_channel(c.z, g.pivot, g.contrast),
        );
    }
    // 3) 饱和（绕亮度）
    if (abs(g.saturation - 1.0) > 1e-6) {
        let y = luma_rec709(c);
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
    var graded = srgb_decode(c);
    if (s >= 1.0) {
        return graded;
    }
    graded = mix(px, graded, s);
    return graded;
}
