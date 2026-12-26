// 屏幕空间反射步进（半分辨率 compute）。
//
// 口径：
// - **世界空间步进**：`P(t) = origin + dir·t`，每步用 `frame.view_proj` 投影回屏幕取 uv 与
//   视深（`clip.w`，与 SSAO/调试图 MODE_DEPTH 同口径），不引入视图矩阵（UBO 无 view 矩阵，
//   352B 契约不动）。
// - 命中判定：相邻两次有效采样的 NDC z 差由正转负（射线点先落在表面之前、后落到表面
//   之后，说明线段在这两步之间穿过几何），命中后 4 次二分细化。深度差直接用采样点的
//   `clip.z / clip.w` 与深度图比较，两者同源同量纲（reverse-Z 下越近越大），不经
//   `clip_w` 这类「对 clip 点求视距」的换算。轮廓边缘的深度是跳变的（球面直接跳到
//   地面），「差值落在容差内」的旧判据会把从物体旁边擦过的射线也判成命中，表现为物体
//   外圈一圈假反射；变号本身就能把这类跳变排除掉。
// - 天空（reverse-Z 深度 <= 1e-6）与屏幕外的步直接跳过；起点沿法线抬 2 cm 防自相交。
// - 输出两张半分辨率中间图（本 pass 不做时域；时域与邻域夹取在 ssr_resolve.wgsl）：
//   b0 = 原始反射结果 RGBA16F：rgb = 命中色（从 HDR 拷贝里取，已含曝光），a = 权重 w：
//   `w = gate_roughness · gate_distance · edge_fade · intensity`，clamp 到 0..1；
//   b1 = 命中面视距键 R32F：像素中心、零相位步进得到的命中面视距 `clip.w`。
//   w = 0 表示「这次不接管」，解析 pass 靠它做质量加权。
// - 粗糙度门控：`perceptualRoughness > roughness_cutoff` 的像素直接写 0，反射交给 IBL。
// - 时域：本帧结果与「上一帧同奇偶历史」按本像素看见的表面点重投影后混合（质量加权），
//   抖动用 Halton(2,3) 在本像素内偏移。历史视距存两通道：r = 表面点视距（相机/遮挡），
//   g = 命中面视距（场景物体是否移动），两者同时通过才接纳历史。
//   不做 Hi-Z（线性步进）。

// #import core/frame
// #import lighting/ibl
// #import lighting/ssr

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(2) var hdr_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(1) @binding(4) var gbuf_sampler: sampler;
@group(1) @binding(5) var matparam_tex: texture_2d<f32>;
@group(2) @binding(0) var raw_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(1) var key_out: texture_storage_2d<r32float, write>;

var<immediate> push: PushSsr;

fn inside(uv: vec2f) -> bool {
    return uv.x >= 0.0 && uv.x < 1.0 && uv.y >= 0.0 && uv.y < 1.0;
}

// 步进结果：命中色、权重、命中表面视距（时域重投影用）。
struct SsrHit {
    color: vec3f,
    weight: f32,
    // 命中表面的视距（clip.w，米）：历史图存它用于下一帧判遮挡/去鬼影。
    surface_w: f32,
}

fn none_hit() -> SsrHit {
    return SsrHit(vec3f(0.0), 0.0, 0.0);
}

// 半分辨率 compute 下的 Toksvig 屏幕空间法线方差粗糙度撑开（与合成端 `ibl_roughness` 同口径）：
// compute 无硬件 `dpdx/dpdy`，用本全分辨率像素与右、下邻像素的法线差分近似导数方差，
// 把枝叶/帘布刺绣等高频凹凸表面的局部低粗糙度纹素撑开，避免在粗糙面上打出散射噪点。
fn ssr_roughness_2x2(pix: vec2i, full_max: vec2i, n: vec3f, v: vec3f, raw_roughness: f32) -> f32 {
    let px_r = min(pix + vec2i(1, 0), full_max);
    let px_d = min(pix + vec2i(0, 1), full_max);
    // 天空邻像素（depth <= 1e-6）或零法线回退至当前法线 n，防止 normalize(0) 产出 NaN 污染时域历史。
    let dr = textureLoad(depth_tex, px_r, 0).r;
    let dd = textureLoad(depth_tex, px_d, 0).r;
    let nr = select(n, ibl_normal(safe_normalize(textureLoad(normal_tex, px_r, 0).xyz, n), v), dr > 1e-6);
    let nd = select(n, ibl_normal(safe_normalize(textureLoad(normal_tex, px_d, 0).xyz, n), v), dd > 1e-6);
    let dn_x = nr - n;
    let dn_y = nd - n;
    let variance = dot(dn_x, dn_x) + dot(dn_y, dn_y);
    return clamp(sqrt(raw_roughness * raw_roughness + variance), 0.0, 1.0);
}

// 对单个半分辨率采样做一次步进，返回本帧结果（不含时域）。
fn trace_ssr(uv: vec2f, pix: vec2i, depth: f32, phase: f32) -> SsrHit {
    let full = vec2f(f32(max(push.full_w, 1u)), f32(max(push.full_h, 1u)));
    let full_max = vec2i(max(i32(push.full_w) - 1, 0), max(i32(push.full_h) - 1, 0));
    let full_hi = full - vec2f(1.0);
    let matparam = textureLoad(matparam_tex, pix, 0);
    // 先按原始材质粗糙度做快速早退，省掉粗糙表面的反投影与邻居法线读取
    if (matparam.b > push.roughness_cutoff) {
        return none_hit();
    }
    let world = world_from_depth(uv, depth, frame.inv_view_proj);
    let v = safe_normalize(frame.camera_pos.xyz - world, vec3f(0.0, 0.0, 1.0));
    let n_raw = safe_normalize(textureLoad(normal_tex, pix, 0).xyz, vec3f(0.0, 1.0, 0.0));
    // 法线翻到视向侧（双面几何），与合成端 `ibl_environmental` 同口径
    let n = ibl_normal(n_raw, v);
    let perceptual_roughness = ssr_roughness_2x2(pix, full_max, n, v, matparam.b);
    // 粗糙度门控（含 2×2 法线方差撑开）：模糊面与高频凹凸面交给 IBL，屏幕空间反射只服务平滑镜面
    if (perceptual_roughness > push.roughness_cutoff) {
        return none_hit();
    }
    let dir = reflect(-v, n);
    let origin = world + n * 0.02;
    let t_min = 0.25;
    let steps = max(push.steps, 1u);
    // 对数步进：近处步密（薄物体/近场反射不发虚），远处步疏。
    let max_t = max(push.max_t, t_min * 1.01);
    let ratio = exp(log(max_t / t_min) / f32(steps));
    // 裁剪空间线性步进：把射线起点和方向提前投到 clip 空间，步进与二分循环内只需一次 FMA，省掉每步 mat4×vec4。
    let clip_origin = frame.view_proj * vec4f(origin, 1.0);
    let clip_dir = frame.view_proj * vec4f(dir, 0.0);

    // 上一次有效采样的深度差（在 NDC z 上比较）。哨兵取「在几何后面」，保证必须先见到 delta > 0
    // （射线点在表面之前）才谈得上穿过表面，排除轮廓边缘的假命中外壳。
    var prev_delta = -1.0;
    // 上一个「明确在几何之前」的采样点（reverse-Z 下 delta > 0），用于二分细化前界。
    var front_t = t_min;
    var hit_t = t_min;
    var found = false;
    // 步内抖动：用首步 pow + 逐次连乘 ratio 替代循环内每步 pow。
    var t = t_min * pow(ratio, 1.0 + phase);
    var i = 0u;
    loop {
        if (i >= steps) {
            break;
        }
        let clip = clip_origin + clip_dir * t;
        if (clip.w <= 0.0) {
            break;
        }
        let suv = clip_to_uv(clip);
        if (inside(suv)) {
            let spix = vec2i(clamp(suv * full, vec2f(0.0), full_hi));
            let sd = textureLoad(depth_tex, spix, 0).r;
            if (sd > 1e-6) {
                let delta = clip.z / clip.w - sd;
                if (delta < 0.0 && prev_delta > 0.0) {
                    // 仅在深度确实由前转后时才读法线判朝向，零法线安全兜底。
                    let hit_n = safe_normalize(textureLoad(normal_tex, spix, 0).xyz, -dir);
                    if (dot(hit_n, dir) < -0.05) {
                        hit_t = t;
                        found = true;
                        break;
                    }
                }
                if (delta > 0.0) {
                    front_t = t;
                }
                prev_delta = delta;
            }
        }
        t = t * ratio;
        i = i + 1u;
    }
    if (!found) {
        return none_hit();
    }

    // 二分细化：front_t 在几何之前（命中条件保证之前至少见过一次 delta > 0），hit_t 在之后。
    var t0 = front_t;
    var t1 = hit_t;
    for (var k = 0u; k < 4u; k = k + 1u) {
        let tm = 0.5 * (t0 + t1);
        let clip = clip_origin + clip_dir * tm;
        if (clip.w <= 0.0) {
            break;
        }
        let suv = clip_to_uv(clip);
        if (!inside(suv)) {
            break;
        }
        let spix = vec2i(clamp(suv * full, vec2f(0.0), full_hi));
        let sd = textureLoad(depth_tex, spix, 0).r;
        if (sd <= 1e-6) {
            t0 = tm;
            continue;
        }
        if (clip.z / clip.w > sd) {
            t0 = tm;
        } else {
            t1 = tm;
        }
    }

    let final_clip = clip_origin + clip_dir * t1;
    if (final_clip.w <= 0.0) {
        return none_hit();
    }
    let final_uv = clip_to_uv(final_clip);
    if (!inside(final_uv)) {
        return none_hit();
    }
    // 复核（世界尺度）：把射线收敛点与命中像素重建出的表面点比距离，过滤轮廓跳变与薄片假命中。
    let hit_point = origin + dir * (0.5 * (t0 + t1));
    let hpix = vec2i(clamp(final_uv * full, vec2f(0.0), full_hi));
    let hdepth = textureLoad(depth_tex, hpix, 0).r;
    if (hdepth <= 1e-6) {
        return none_hit();
    }
    let surface_point = world_from_depth(final_uv, hdepth, frame.inv_view_proj);
    let diff = surface_point - hit_point;
    let thick = max(push.thickness, 1e-3);
    if (dot(diff, diff) > thick * thick) {
        return none_hit();
    }
    let color = textureSampleLevel(hdr_tex, gbuf_sampler, final_uv, 0.0).rgb;
    // 权重三项：粗糙度、距离、屏幕边缘（边缘的命中会被裁掉，不可信）
    let gate_roughness = saturate(1.0 - perceptual_roughness / max(push.roughness_cutoff, 1e-3));
    let gate_distance = 1.0 - smoothstep(push.max_t * 0.6, push.max_t, t1);
    let border = min(min(final_uv.x, 1.0 - final_uv.x), min(final_uv.y, 1.0 - final_uv.y));
    let edge = saturate(border / max(push.edge_fade, 1e-4));
    let w = clamp(gate_roughness * gate_distance * edge * push.intensity, 0.0, 1.0);
    return SsrHit(color, w, world_view_w(frame.view_proj, surface_point));
}

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let half = vec2u(max(push.half_w, 1u), max(push.half_h, 1u));
    if (gid.x >= half.x || gid.y >= half.y) {
        return;
    }
    let full = vec2f(f32(max(push.full_w, 1u)), f32(max(push.full_h, 1u)));
    let half_f = vec2f(half);
    // 抖动：在本像素内偏移采样中心（半分辨率像素单位），时域累积把二值命中的抖动平均掉。
    let uv = (vec2f(gid.xy) + vec2f(0.5) + push.jitter) / half_f;
    let pix = vec2i(clamp(uv * full, vec2f(0.0), full - vec2f(1.0)));
    let depth = textureLoad(depth_tex, pix, 0).r;

    var color = vec3f(0.0);
    var w = 0.0;
    if (depth > 1e-6) {
        let res = trace_ssr(uv, pix, depth, push.jitter.x);
        color = res.color;
        w = res.weight;
    }
    let out_pix = vec2i(gid.xy);
    textureStore(raw_out, out_pix, vec4f(color, w));

    // 命中面视距键必须与抖动相位无关，只在时域开启时才需要。
    var key_hit_w = 0.0;
    if (push.temporal_weight > 0.0) {
        let uv_c = (vec2f(gid.xy) + vec2f(0.5)) / half_f;
        let pix_c = vec2i(clamp(uv_c * full, vec2f(0.0), full - vec2f(1.0)));
        let depth_c = textureLoad(depth_tex, pix_c, 0).r;
        if (depth_c > 1e-6) {
            key_hit_w = trace_ssr(uv_c, pix_c, depth_c, 0.0).surface_w;
        }
    }
    textureStore(key_out, out_pix, vec4f(key_hit_w, 0.0, 0.0, 0.0));
}
