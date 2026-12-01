// 反射合成（10.3，全分辨率全屏 pass）。
//
// 读 `hdr_copy`（合成原图）与半分辨率反射图，写回 HDR 目标：
//   `HDR = hdr_copy + w · (命中色 − 原本的 IBL 高光 · EXPOSURE)`
// - `命中色` 来自 HDR 拷贝，已含曝光；`ibl_specular_from` 重算的正是合成端加进 HDR 的那一项
//   （* EXPOSURE 后才进 HDR），所以「减掉它、换成命中色」不会双重计环境光。
// - `w = 0`（天窗/粗糙面/未命中/边缘淡出到 0）时只是加 0，IEEE 精确恒等。
// - IBL 关（`frame.ibl_enabled == 0`）时不减任何东西（合成端那时也没有 IBL 高光）。
// - 不做混合：全屏管线写满每像素，所以 `clear: None` 也不需要读旧 HDR。

// #import frame
// #import fullscreen
// #import ibl
// #import brdf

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
    // 半分辨率反射图手写双线性上采样：storage 图停在 GENERAL 布局，不能配 sampler，
    // 四邻域 textureLoad 加权即可消掉半分辨率的阶梯（判定 4 的「无拉丝/块状」靠它）。
    // 权重再按深度相似度收紧：轮廓处两半分辨率的邻居分属球面与地面（深度差一个球），
    // 纯双线性会把地面的反射糊到球面上，表现为球边一圈半透明外壳。
    let half = vec2f(textureDimensions(reflection));
    let texel = in.uv * half - vec2f(0.5);
    let i0 = vec2i(floor(texel));
    let f = texel - floor(texel);
    let hi = vec2i(half) - vec2i(1);
    let depth = textureSampleLevel(depth_tex, gbuf_sampler, in.uv, 0.0).r;
    // 核宽度按表面朝向分档：平面地板（法线朝上）用 5×5，把半分辨率二进制命中的
    // 覆盖率噪声抹平；球面这类曲面用 3×3，否则 5×5 会跨着轮廓把反射采样成一串珠子。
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
            // 天空邻居不参与（否则反射会被糊上天空色）；深度差超过 5%（reverse-Z 深度不是
            // 线性量，用相对容差即可判轮廓两侧）的邻居也剔除。
            var sim = 0.0;
            if (td > 1e-6 && depth > 1e-6) {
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
    if (depth <= 1e-6 || w <= 0.0) {
        return base;
    }
    let albedo = textureSampleLevel(albedo_tex, gbuf_sampler, in.uv, 0.0);
    let matparam = textureSampleLevel(matparam_tex, gbuf_sampler, in.uv, 0.0);
    let pixel = getStandardPixelParams(albedo.rgb, matparam.r, matparam.b, matparam.a);
    let world = world_from_depth(in.uv, depth);
    let v = normalize(frame.camera_pos.xyz - world);
    let n_raw = normalize(textureSampleLevel(normal_tex, gbuf_sampler, in.uv, 0.0).xyz);
    let n = ibl_normal(n_raw, v);
    let no_v = clampNoV(saturate(dot(n, v)));
    let p_ibl = ibl_roughness(n, matparam.b);
    // 10.6.2：目标像素粗糙度软门控（截止 0.35），拦住半分辨率 3×3/5×5 上采样核把光滑邻居的命中
    // 渗漏到相邻粗糙像素（如枝叶、粗糙石面）上。
    let gate_target_r = saturate(1.0 - p_ibl / 0.35);
    let w_eff = w * gate_target_r;
    if (w_eff <= 0.0) {
        return base;
    }
    // 10.6.2：split-sum 镜面 BRDF 积分第二项 `f_env = F0 * A + B`。
    // `r.rgb` 是命中表面的离去辐射度 L_i（已含曝光），必须乘上目标表面的 Fresnel/DFG 项 `f_env`，
    // 才能与同像素被替换的 `spec = prefiltered * f_env * ibl_intensity` 处于同一物理量纲。
    let ab = ibl_dfg(dfg_lut, ibl_sampler, no_v, p_ibl);
    let f_env = pixel.f0 * ab.x + vec3f(ab.y);
    let ssr_spec = r.rgb * f_env;
    var spec = vec3f(0.0);
    if (frame.ibl_enabled != 0u) {
        spec = ibl_prefiltered(env_cube, ibl_sampler, reflect(-v, n), p_ibl, IBL_MAX_MIP)
            * f_env
            * frame.ibl_intensity;
    }
    // 反射替换该像素原本的 IBL 高光（而不是叠加），ssr_spec 与 spec * EXPOSURE 都在同一曝光与 BRDF 量纲
    return vec4f(base.rgb + w_eff * (ssr_spec - spec * EXPOSURE), base.a);
}
