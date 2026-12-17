// 反射合成（全分辨率全屏 pass）。
//
// 读 `hdr_copy`（合成原图，alpha 携带 gbuffer_composite 施加的 spec_occ）、半分辨率反射图、
// 全分辨率 SCGI 辐照度与 SSAO，写回 HDR 目标：
//   `HDR = max(hdr_copy.rgb + w · (命中色 − 原本写入 HDR 的环境高光 · EXPOSURE), 0)`
// - `命中色` 来自 HDR 拷贝，已含曝光；被替换的环境高光包含按 `hdr_copy.a` 遮蔽后的室外 IBL 高光，
//   以及同口径重建的 SCGI 室内低频高光基底，避免命中处双算偏亮或过度扣减成负值死黑。
// - `w = 0`（天窗/粗糙面/未命中/边缘淡出到 0）时只是加 0，IEEE 精确恒等。
// - IBL 关（`frame.ibl_enabled == 0`）时不减任何东西（合成端那时也没有 IBL/室内高光）。
// - 不做混合：全屏管线写满每像素，所以 `clear: None` 也不需要读旧 HDR。

// #import core/frame
// #import core/fullscreen
// #import lighting/ibl
// #import lighting/brdf

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var albedo_tex: texture_2d<f32>;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(1) @binding(4) var gbuf_sampler: sampler;
@group(1) @binding(5) var matparam_tex: texture_2d<f32>;
@group(2) @binding(0) var env_cube: texture_cube<f32>;
@group(2) @binding(1) var ibl_sampler: sampler;
@group(2) @binding(2) var dfg_lut: texture_2d<f32>;
@group(3) @binding(0) var reflection: texture_2d<f32>;
@group(3) @binding(1) var hdr_copy: texture_2d<f32>;
@group(4) @binding(0) var scgi_irradiance: texture_2d<f32>;
@group(5) @binding(0) var ssao_ao: texture_2d<f32>;

// SCGI 辐照度采样：坐标按尺寸钳制，GI 关闭绑定 1×1 兜底图时不越界。
fn scgi_at(pixel: vec2i) -> vec4f {
    let size = vec2i(vec2u(textureDimensions(scgi_irradiance)));
    let coord = clamp(pixel, vec2i(0), size - vec2i(1));
    return textureLoad(scgi_irradiance, coord, 0);
}

// SSAO 采样：坐标按尺寸钳制，SSAO 关闭绑定 1×1 白图时恒返 1.0。
fn ssao_at(pixel: vec2i) -> f32 {
    let size = vec2i(vec2u(textureDimensions(ssao_ao)));
    let coord = clamp(pixel, vec2i(0), size - vec2i(1));
    return textureLoad(ssao_ao, coord, 0).r;
}

// 深度反投影（与 gbuffer_composite / ssao / ssr 同式；各入口自己带一份，公共片段里
// 不放它，避免 import 顺序影响 `frame` 的可见性）。
fn world_from_depth(uv: vec2f, depth: f32) -> vec3f {
    let ndc = vec3f(uv.x * 2.0 - 1.0, 1.0 - 2.0 * uv.y, depth);
    let clip = vec4f(ndc, 1.0);
    let world = frame.inv_view_proj * clip;
    return world.xyz / world.w;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let base = textureSampleLevel(hdr_copy, gbuf_sampler, in.uv, 0.0);
    let depth = textureSampleLevel(depth_tex, gbuf_sampler, in.uv, 0.0).r;
    // 天空像素提前返回：避免对零法线 normalize 产生 NaN，并跳过整个 9-tap/25-tap 上采样核；恢复 HDR alpha = 1。
    if (depth <= 1e-6) {
        return vec4f(base.rgb, 1.0);
    }
    // 半分辨率反射图深度感知双边上采样：storage 图停在 GENERAL 布局，邻域 textureLoad 加权
    // 消除半分辨率阶梯，并按深度相似度拦住跨轮廓渗漏。
    let half = vec2f(textureDimensions(reflection));
    let texel = in.uv * half - vec2f(0.5);
    let i0 = vec2i(floor(texel));
    let hi = vec2i(half) - vec2i(1);
    // 核宽度按表面朝向分档：平面地板（法线朝上）用 5×5，曲面用 3×3 避免跨轮廓成串。
    let n_raw0 = textureSampleLevel(normal_tex, gbuf_sampler, in.uv, 0.0).xyz;
    // 核宽以「半分辨率 texel」为单位定义（地板 5×5、曲面 3×3）；反射图改全分辨率后
    // 同样的世界足迹需要按比例放大（半分辨率 = 基准 1 倍，全分辨率 = 2 倍），否则
    // 覆盖率噪声会随分辨率变细重新露出来。基准永远是半分辨率，不受 scale 影响。
    let dim_full = f32(textureDimensions(depth_tex).x);
    let kernel_scale = i32(clamp(2.0 * half.x / max(dim_full, 1.0), 1.0, 4.0));
    let radius = select(1, 2, abs(normalize(n_raw0).y) > 0.9) * kernel_scale;
    var csum = vec3f(0.0);
    var wsum = 0.0;
    // 权重通道单独累积：只有真正命中（a > 0）的邻居才允许贡献颜色。未命中的邻居存的是
    // 0，若按几何权重一起平均，就会把命中色拉黑，在反射边界留下一圈暗色毛刺。
    var wacc = 0.0;
    // 5×5 帐篷权重（半分辨率整像素步长的更宽核）：
    //   - 半分辨率的命中是「每格一次」的二进制结果，2×2 双线性会在反射区边界留下逐格
    //     明暗交替的锯齿；3×3 只能软化一格，掠射角下的长条毛刺还会漏出来；
    //   - 5×5（±2 半分辨率 texel ≈ ±4 屏幕像素）+ 深度相似度门控，边界才真正变成一段
    //     覆盖率渐变，又不会跨过轮廓把别的表面糊进来。
    for (var oy = -radius; oy <= radius; oy = oy + 1) {
        for (var ox = -radius; ox <= radius; ox = ox + 1) {
            let o = vec2i(ox, oy);
            let ip = clamp(i0 + o, vec2i(0), hi);
            let d = vec2f(texel - vec2f(i0 + o) - vec2f(0.5));
            let inv = 1.0 / f32(max(radius, 1));
            let bw = max(0.0, 1.0 - abs(d.x) * inv) * max(0.0, 1.0 - abs(d.y) * inv);
            if (bw <= 0.0) {
                continue;
            }
            let tuv = (vec2f(ip) + vec2f(0.5)) / half;
            let td = textureSampleLevel(depth_tex, gbuf_sampler, tuv, 0.0).r;
            // 天空邻居不参与（否则反射会被糊上天空色）；深度差超过 5% 的邻居也剔除。
            var sim = 0.0;
            if (td > 1e-6) {
                sim = select(0.0, 1.0, abs(td - depth) < max(1e-4, depth * 0.05));
            }
            let wgt = bw * sim;
            let rc = textureLoad(reflection, ip, 0);
            let wa = wgt * clamp(rc.a, 0.0, 1.0);
            csum = csum + rc.rgb * wa;
            wacc = wacc + wa;
            wsum = wsum + wgt;
        }
    }
    // 命中色按「命中权重」归一，覆盖率按「几何权重」归一：前者不被未命中邻居污染，
    // 后者让半分辨率边界变成一段柔和的覆盖率渐变（而不是逐格二值跳变）。
    var r = vec3f(0.0);
    var w = 0.0;
    if (wacc > 1e-5) {
        r = csum / wacc;
        w = clamp(wacc / max(wsum, 1e-5), 0.0, 1.0);
    }
    if (w <= 0.0) {
        return vec4f(base.rgb, 1.0);
    }
    let albedo = textureSampleLevel(albedo_tex, gbuf_sampler, in.uv, 0.0);
    let matparam = textureSampleLevel(matparam_tex, gbuf_sampler, in.uv, 0.0);
    let pixel = getStandardPixelParams(albedo.rgb, matparam.r, matparam.b, matparam.a);
    let world = world_from_depth(in.uv, depth);
    let v = normalize(frame.camera_pos.xyz - world);
    let n_raw = normalize(n_raw0);
    let n = ibl_normal(n_raw, v);
    let no_v = clampNoV(saturate(dot(n, v)));
    let p_ibl = ibl_roughness(n, matparam.b);
    // 目标像素粗糙度软门控（截止 0.35），拦住半分辨率上采样核把光滑邻居的命中渗漏到粗糙表面。
    let gate_target_r = saturate(1.0 - p_ibl / 0.35);
    let w_eff = w * gate_target_r;
    if (w_eff <= 0.0) {
        return vec4f(base.rgb, 1.0);
    }
    // split-sum 镜面 BRDF 积分第二项 `f_env = F0 * A + B`：使 ssr_spec 与被替换的 IBL 高光同量纲。
    let ab = ibl_dfg(dfg_lut, ibl_sampler, no_v, p_ibl);
    let f_env = pixel.f0 * ab.x + vec3f(ab.y);
    let ssr_spec = r.rgb * f_env;
    var spec = vec3f(0.0);
    if (frame.ibl_enabled != 0u) {
        let spec_occ = clamp(base.a, 0.0, 1.0);
        spec = ibl_prefiltered(env_cube, ibl_sampler, reflect(-v, n), p_ibl, IBL_MAX_MIP)
            * f_env
            * frame.ibl_intensity
            * spec_occ;
        if (frame.scgi.x != 0u) {
            let so_strength = clamp(bitcast<f32>(frame.scgi.z), 0.0, 1.0);
            if (so_strength > 0.0) {
                let px_coord = vec2i(i32(in.clip.x), i32(in.clip.y));
                let irr = scgi_at(px_coord);
                let cov = clamp(irr.a, 0.0, 1.0);
                if (cov > 0.0) {
                    let gi_intensity = max(bitcast<f32>(frame.scgi.y), 0.0);
                    let ao = ssao_at(px_coord);
                    let no_v_raw = clampNoV(saturate(dot(n_raw, v)));
                    let local_spec_occ = ibl_local_specular_occlusion(
                        no_v_raw,
                        matparam.b,
                        matparam.g,
                        ao,
                    );
                    let eff_local = mix(1.0, local_spec_occ, cov * so_strength);
                    let indoor_weight = max(eff_local - spec_occ, 0.0);
                    let irr_raw = irr.rgb * 100.0;
                    spec = spec + scgi_indoor_specular(irr_raw, gi_intensity, f_env, indoor_weight);
                }
            }
        }
    }
    // 反射按同遮蔽与室内基底口径替换原本加进 HDR 的环境高光，钳制非负防采样偏差把阴影表面扣成死黑；写回 alpha = 1。
    let out_rgb = max(base.rgb + w_eff * (ssr_spec - spec * EXPOSURE), vec3f(0.0));
    return vec4f(out_rgb, 1.0);
}
