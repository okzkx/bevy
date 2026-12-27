// 反射合成（全分辨率全屏 pass）。
//
// 读 `hdr_copy`（合成原图，alpha 携带 gbuffer_composite 施加的 spec_occ）、半分辨率反射图、
// 全分辨率 SCGI 辐照度与 SSAO，写回 HDR 目标：
//   `HDR = max(hdr_copy.rgb + w · (命中色 − 原本写入 HDR 的环境高光 · EXPOSURE), 0)`
// - `命中色` 来自 HDR 拷贝，已含曝光；被替换的环境高光包含按 `hdr_copy.a` 遮蔽后的室外 IBL 高光，
//   以及同口径重建的 SCGI 室内低频高光基底，避免命中处双算偏亮或过度扣减成负值死黑。
// - `w = 0`（天窗/粗糙面/未命中/边缘淡出到 0）时只是加 0，IEEE 精确恒等。
// - IBL 关（`frame.ibl_enabled == 0`）时，若 SCGI 开启仍按同口径扣减其室内低频高光基底，两者皆关时不扣减。
// - 不做混合：全屏管线写满每像素，所以 `clear: None` 也不需要读旧 HDR。

// #import core/frame
// #import core/fullscreen
// #import lighting/ibl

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

struct PushReflectionComposite {
    roughness_cutoff: f32,
}
var<immediate> push: PushReflectionComposite;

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

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    // 屏幕空间法线导数必须在一致控制流内计算（早退前完成，避免非一致控制流 dpdx/dpdy 未定义行为）。
    let n_raw0 = textureSampleLevel(normal_tex, gbuf_sampler, in.uv, 0.0).xyz;
    let n_raw = safe_normalize(n_raw0, vec3f(0.0, 1.0, 0.0));
    let dn_x = dpdx(n_raw);
    let dn_y = dpdy(n_raw);
    let n_variance = dot(dn_x, dn_x) + dot(dn_y, dn_y);

    let base = textureSampleLevel(hdr_copy, gbuf_sampler, in.uv, 0.0);
    let depth = textureSampleLevel(depth_tex, gbuf_sampler, in.uv, 0.0).r;
    // 天空像素提前返回：跳过整个上采样核；恢复 HDR alpha = 1。
    if (depth <= 1e-6) {
        return vec4f(base.rgb, 1.0);
    }
    // 粗糙表面早退：与步进端共用同一粗糙度阈值，避免硬编码截断与平滑面双重衰减。
    let matparam = textureSampleLevel(matparam_tex, gbuf_sampler, in.uv, 0.0);
    let p_ibl = ibl_roughness_from_variance(matparam.b, n_variance);
    let cutoff = max(push.roughness_cutoff, 1e-3);
    if (p_ibl >= cutoff) {
        return vec4f(base.rgb, 1.0);
    }
    // 仅在阈值边界（85%..100%）做平滑收口，避免跨粗糙边界的硬边。
    let edge_guard = smoothstep(cutoff, cutoff * 0.85, p_ibl);

    // 半分辨率反射图深度感知双边上采样：storage 图停在 GENERAL 布局，邻域 textureLoad 加权
    // 消除半分辨率阶梯，并按深度相似度拦住跨轮廓渗漏。
    let half = vec2f(textureDimensions(reflection));
    let inv_half = vec2f(1.0) / half;
    // texel 落在当前半分辨率纹素坐标空间内，i0 指向所属半分辨率纹素，核距与 tuv 纹素中心严格同源。
    let texel = in.uv * half;
    let i0 = vec2i(floor(texel));
    let hi = vec2i(half) - vec2i(1);
    // 核宽以「半分辨率 texel」为单位定义（平面地板 5×5、曲面 3×3），按分辨率比例缩放保持世界足迹一致。
    let dim_full = f32(textureDimensions(depth_tex).x);
    let kernel_scale = i32(clamp(2.0 * half.x / max(dim_full, 1.0), 1.0, 4.0));
    let radius = select(1, 2, abs(n_raw.y) > 0.9) * kernel_scale;
    let inv_radius = 1.0 / f32(max(radius, 1));
    let depth_thresh = max(1e-4, depth * 0.05);
    var csum = vec3f(0.0);
    var wsum = 0.0;
    var wacc = 0.0;
    for (var oy = -radius; oy <= radius; oy = oy + 1) {
        for (var ox = -radius; ox <= radius; ox = ox + 1) {
            let o = vec2i(ox, oy);
            let d = texel - (vec2f(i0 + o) + vec2f(0.5));
            let bw = max(0.0, 1.0 - abs(d.x) * inv_radius) * max(0.0, 1.0 - abs(d.y) * inv_radius);
            if (bw <= 0.0) {
                continue;
            }
            let ip = clamp(i0 + o, vec2i(0), hi);
            let tuv = (vec2f(ip) + vec2f(0.5)) * inv_half;
            let td = textureSampleLevel(depth_tex, gbuf_sampler, tuv, 0.0).r;
            // 天空邻居与深度差超过 5% 的邻居直接跳过，省掉无用反射图读取。
            if (td <= 1e-6 || abs(td - depth) >= depth_thresh) {
                continue;
            }
            let rc = textureLoad(reflection, ip, 0);
            let wa = bw * clamp(rc.a, 0.0, 1.0);
            csum = csum + rc.rgb * wa;
            wacc = wacc + wa;
            wsum = wsum + bw;
        }
    }
    var r = vec3f(0.0);
    var w = 0.0;
    if (wacc > 1e-5) {
        r = csum / wacc;
        w = clamp(wacc / max(wsum, 1e-5), 0.0, 1.0);
    }
    let w_eff = w * edge_guard;
    if (w_eff <= 0.0) {
        return vec4f(base.rgb, 1.0);
    }
    let albedo = textureSampleLevel(albedo_tex, gbuf_sampler, in.uv, 0.0);
    let pixel = getStandardPixelParams(albedo.rgb, matparam.r, matparam.b, matparam.a);
    let world = world_from_depth(in.uv, depth, frame.inv_view_proj);
    let v = safe_normalize(frame.camera_pos.xyz - world, vec3f(0.0, 0.0, 1.0));
    let n = ibl_normal(n_raw, v);
    let no_v = clampNoV(saturate(dot(n, v)));
    // split-sum 镜面 BRDF 积分第二项 `f_env = F0 * A + B`：使 ssr_spec 与被替换的 IBL 高光同量纲。
    let ab = ibl_dfg(dfg_lut, ibl_sampler, no_v, p_ibl);
    let f_env = pixel.f0 * ab.x + vec3f(ab.y);
    let ssr_spec = r.rgb * f_env;
    var spec = vec3f(0.0);
    let spec_occ = clamp(base.a, 0.0, 1.0);
    if (frame.ibl_enabled != 0u) {
        spec = ibl_prefiltered(env_cube, ibl_sampler, reflect(-v, n), p_ibl, IBL_MAX_MIP)
            * f_env
            * frame.ibl_intensity
            * spec_occ;
    }
    // 无论 IBL 开或关，只要 SCGI 合成写入了室内低频高光基底，SSR 均按同口径扣减防纯叠加过能。
    if (frame.scgi.x != 0u) {
        let so_strength = clamp(bitcast<f32>(frame.scgi.z), 0.0, 1.0);
        if (frame.ibl_enabled == 0u || so_strength > 0.0) {
            let px_coord = vec2i(i32(in.clip.x), i32(in.clip.y));
            let irr = scgi_at(px_coord);
            let cov = clamp(irr.a, 0.0, 1.0);
            if (cov > 0.0) {
                let gi_intensity = max(bitcast<f32>(frame.scgi.y), 0.0);
                let ao = ssao_at(px_coord);
                // 与 gbuffer_composite 统一使用翻正面 no_v 与 specular AA 粗糙度 p_ibl，消除局部遮蔽扣减口径偏差。
                let local_spec_occ = ibl_local_specular_occlusion(
                    no_v,
                    p_ibl,
                    matparam.g,
                    ao,
                );
                let eff_local = mix(1.0, local_spec_occ, cov * so_strength);
                let indoor_weight = select(
                    cov * max(eff_local - spec_occ, 0.0),
                    cov * eff_local,
                    frame.ibl_enabled == 0u,
                );
                let irr_raw = irr.rgb * GI_INV_PRE_EXPOSURE;
                spec = spec + scgi_indoor_specular(irr_raw, gi_intensity, f_env, indoor_weight);
            }
        }
    }
    // 反射按同遮蔽与室内基底口径替换原本加进 HDR 的环境高光，钳制非负防采样偏差把阴影表面扣成死黑；写回 alpha = 1。
    let out_rgb = max(base.rgb + w_eff * (ssr_spec - spec * EXPOSURE), vec3f(0.0));
    return vec4f(out_rgb, 1.0);
}
