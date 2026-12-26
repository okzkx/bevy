// Bloom prefilter（全屏）：HDR 线性输入 → 亮度阈值 + soft knee 提亮部
// ——Kawase 双滤波链的源头级（半分辨率目标）。
//
// 接口：set0 = G-buffer 采样集（只用 b2 hdr / b4 采样器，其余 binding 闲置）。
// 阈值常量：软膝起点 1.0（HDR 域 >1 即光晕源）、膝宽 0.5（看图调的）。
// #import core/color_space
// #import core/fullscreen

@group(0) @binding(2) var hdr_tex: texture_2d<f32>;
@group(0) @binding(4) var blit_sampler: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    // 入口清洗 RGBA16F +Inf/NaN，防止 (+Inf)/(+Inf) 产生 NaN 沿 Bloom 滤波链扩散。
    let hdr = sanitize_hdr(textureSampleLevel(hdr_tex, blit_sampler, in.uv, 0.0).rgb);
    let luma = luma_rec709(hdr);
    // soft knee：低于 (1 - knee) 归零，过渡带二次平滑抬升，高于 (1 + knee) 线性保留超阈值部分
    let knee = 0.5;
    let soft = clamp(luma - 1.0 + knee, 0.0, 2.0 * knee);
    let contrib = max(soft * soft / (4.0 * knee + 1e-4), luma - 1.0);
    let scale = select(0.0, contrib / max(luma, 1e-4), luma > 1e-4);
    return vec4f(hdr * scale, 1.0);
}
