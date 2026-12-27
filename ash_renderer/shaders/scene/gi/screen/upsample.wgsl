// 全分辨率双边上采样（2D 8×8 workgroup + 4×4 共享内存预取与预解码）：
// - 工作组前 16 线程一次性把覆盖 8×8 全分辨率块所需的全部 4×4 低分邻域（含 L0/L1 解码与 guide_pos/norm）
//   预取进 var<workgroup> 共享内存，降低每组全局纹理读带宽；
// - 亚像素坐标严格对齐 screen_guide 的 (1,1) 代表点中心（(pixel - 1.0) * 0.25，零 0.5px 偏移）；
// - 使用线性法线权重（nd^1）配高斯平方平面距离停边权与同曲面 +0.01 平滑兜底，
//   仅跳过体积内查表未命中（w < 0.0）并保留体积外零覆盖平滑淡出，剪影权重坍缩零全局读直取共享内存最佳邻域。
// #import core/frame
// #import gi/cell
// #import gi/compression

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var scgi_l0_in: texture_2d<f32>;
@group(2) @binding(1) var scgi_l1x_in: texture_2d<f32>;
@group(2) @binding(2) var scgi_l1y_in: texture_2d<f32>;
@group(2) @binding(3) var scgi_l1z_in: texture_2d<f32>;
@group(2) @binding(12) var guide_pos_in: texture_storage_2d<rgba32float, read>;
@group(2) @binding(13) var guide_norm_in: texture_storage_2d<rgba16float, read>;
@group(2) @binding(16) var scgi_irradiance_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(18) var flat_normal_tex: texture_2d<f32>;
@group(2) @binding(19) var scgi_sky_open_out: texture_storage_2d<r32float, write>;

struct PushUpsample {
    low_w: u32,
    low_h: u32,
    full_w: u32,
    full_h: u32,
    mode: u32,
    normal_source: u32,
}
var<immediate> push: PushUpsample;

// 覆盖 8×8 全分辨率块 [8*wid .. 8*wid+7] 的低分 2×2 双线性邻域恒落于 [2*wid-1 .. 2*wid+2]（4×4=16 格）。
var<workgroup> lds_gpos: array<vec4f, 16>;
var<workgroup> lds_gnorm: array<vec3f, 16>;
var<workgroup> lds_l0: array<vec4f, 16>;
var<workgroup> lds_l1x: array<vec3f, 16>;
var<workgroup> lds_l1y: array<vec3f, 16>;
var<workgroup> lds_l1z: array<vec3f, 16>;
var<workgroup> lds_sky_open: array<f32, 16>;

fn low_texel_coord(low: vec2i) -> vec2i {
    return clamp(low, vec2i(0), vec2i(i32(push.low_w) - 1, i32(push.low_h) - 1));
}

@compute @workgroup_size(8, 8)
fn cs_main(
    @builtin(global_invocation_id) gid: vec3u,
    @builtin(workgroup_id) wid: vec3u,
    @builtin(local_invocation_index) lid_idx: u32,
) {
    let wg_low_origin = vec2i(i32(wid.x) * 2 - 1, i32(wid.y) * 2 - 1);
    if (lid_idx < 16u) {
        let lx = i32(lid_idx & 3u);
        let ly = i32(lid_idx >> 2u);
        let low = low_texel_coord(wg_low_origin + vec2i(lx, ly));
        let gp = textureLoad(guide_pos_in, low);
        lds_gpos[lid_idx] = gp;
        if (gp.w > 0.0) {
            let gn = textureLoad(guide_norm_in, low).xyz;
            let sample_l0 = textureLoad(scgi_l0_in, low, 0);
            // 保留负值内部空洞哨兵（SCGI_INTERNAL_MISS_COV），正覆盖率钳制至 1.0。
            let cov_signed = min(sample_l0.w, 1.0);
            lds_gnorm[lid_idx] = gn;
            lds_l0[lid_idx] = vec4f(sample_l0.xyz, cov_signed);
            if (cov_signed > 0.0) {
                let sample_l1x_tex = textureLoad(scgi_l1x_in, low, 0);
                let sample_l1x = sample_l1x_tex.xyz;
                let sample_l1y = textureLoad(scgi_l1y_in, low, 0).xyz;
                let sample_l1z = textureLoad(scgi_l1z_in, low, 0).xyz;
                lds_l1x[lid_idx] = l1_decode_rgb(sample_l1x, sample_l0.xyz);
                lds_l1y[lid_idx] = l1_decode_rgb(sample_l1y, sample_l0.xyz);
                lds_l1z[lid_idx] = l1_decode_rgb(sample_l1z, sample_l0.xyz);
                lds_sky_open[lid_idx] = clamp(sample_l1x_tex.a, 0.0, 1.0);
            } else {
                lds_l1x[lid_idx] = vec3f(0.0);
                lds_l1y[lid_idx] = vec3f(0.0);
                lds_l1z[lid_idx] = vec3f(0.0);
                lds_sky_open[lid_idx] = 0.0;
            }
        } else {
            lds_gnorm[lid_idx] = vec3f(0.0);
            lds_l0[lid_idx] = vec4f(0.0);
            lds_l1x[lid_idx] = vec3f(0.0);
            lds_l1y[lid_idx] = vec3f(0.0);
            lds_l1z[lid_idx] = vec3f(0.0);
            lds_sky_open[lid_idx] = 0.0;
        }
    }
    workgroupBarrier();

    if (gid.x >= push.full_w || gid.y >= push.full_h) {
        return;
    }
    let pixel = vec2i(gid.xy);
    let depth = textureLoad(depth_tex, pixel, 0).r;
    let normal_raw = textureLoad(normal_tex, pixel, 0).xyz;
    if (depth <= 0.0 || dot(normal_raw, normal_raw) < 1e-8) {
        textureStore(scgi_irradiance_out, pixel, vec4f(0.0));
        textureStore(scgi_sky_open_out, pixel, vec4f(1.0, 0.0, 0.0, 0.0));
        return;
    }
    let uv = (vec2f(pixel) + vec2f(0.5)) / vec2f(f32(push.full_w), f32(push.full_h));
    let position = world_from_depth(uv, depth, frame.inv_view_proj);
    let shading_normal = scgi_face_normal(normal_raw, position, frame.camera_pos.xyz);
    // 几何双边权重直读前置 9-tap 全分辨率几何平法线，免去全屏 4× 深度反投影；
    // SH 辐照度求值仍使用全分辨率着色法线，保留砖缝/凹凸材质的微表面方向阴影细节。
    var guide_normal = shading_normal;
    if (push.normal_source == 0u) {
        let fn_raw = textureLoad(flat_normal_tex, pixel, 0).xyz;
        // flat_normal_tex 已在 FP32 下完成朝相机翻正，仅归一化不二次翻面。
        if (dot(fn_raw, fn_raw) >= 1e-8) {
            guide_normal = normalize(fn_raw);
        }
    }
    let cam_dist = length(frame.camera_pos.xyz - position);

    // 严格对齐 screen_guide 的 (1,1) 子像素中心（4*low + 1.5），彻底消除 0.5px 恒定错位。
    let low_pos = (vec2f(pixel) - vec2f(1.0)) * 0.25;
    let base = vec2i(floor(low_pos));
    let frac = low_pos - vec2f(base);
    let texel_of = array<vec2i, 4>(vec2i(0, 0), vec2i(1, 0), vec2i(0, 1), vec2i(1, 1));
    let bilinear = array<f32, 4>(
        (1.0 - frac.x) * (1.0 - frac.y),
        frac.x * (1.0 - frac.y),
        (1.0 - frac.x) * frac.y,
        frac.x * frac.y,
    );

    var acc_l0 = vec3f(0.0);
    var acc_l1x = vec3f(0.0);
    var acc_l1y = vec3f(0.0);
    var acc_l1z = vec3f(0.0);
    var acc_sky_open = 0.0;
    var valid_weight_sum = 0.0;
    var attempted_weight = 0.0;

    // 极端轮廓兜底只记共享内存槽下标，零额外全局纹理读取。
    var best_score = 0.0;
    var best_idx = 0u;
    let fallback_plane_limit = max(cam_dist * 0.15, 0.5);
    let fallback_dist_limit = max(cam_dist * 0.35, 1.5);
    let inv_geom_scale = 1.0 / max(cam_dist * 0.01, 1e-4);

    for (var i = 0u; i < 4u; i = i + 1u) {
        let local_low = clamp(base + texel_of[i] - wg_low_origin, vec2i(0), vec2i(3));
        let idx = u32(local_low.y) * 4u + u32(local_low.x);
        let nb_gpos = lds_gpos[idx];
        if (!(nb_gpos.w > 0.0)) {
            continue;
        }
        let sample_l0 = lds_l0[idx];
        // 仅跳过体积内查表未命中空洞（w < 0.0）；体积外零覆盖（0.0）正常计入 attempted_weight 以平滑过渡回 IBL。
        if (sample_l0.w < 0.0) {
            continue;
        }
        let cov = clamp(sample_l0.w, 0.0, 1.0);
        let nb_norm = lds_gnorm[idx];
        let delta = nb_gpos.xyz - position;
        let n_dot = dot(guide_normal, nb_norm);
        let plane = max(abs(dot(delta, guide_normal)), abs(dot(delta, nb_norm)));

        var geom_w = 1.0;
        if (push.mode == 0u) {
            geom_w = scgi_upsample_weight_scaled(position, guide_normal, nb_gpos.xyz, nb_norm, inv_geom_scale);
            // 同曲面/倒角柔和保底（+0.01），消除硬切单点兜底的 4×4 台阶同时不跨深度悬崖漏光。
            if (n_dot > 0.25 && plane < fallback_plane_limit) {
                geom_w = geom_w + 0.01;
            }
        }
        let bw = bilinear[i] * geom_w;
        attempted_weight = attempted_weight + bw;
        let weight = bw * cov;

        if (cov > 0.001) {
            var score = 0.0;
            if (n_dot > 0.25 && plane < fallback_plane_limit) {
                score = (1.0 + n_dot) * cov / (1.0 + plane * 4.0);
            } else {
                let dist = length(delta);
                if (dist < fallback_dist_limit) {
                    score = (0.05 + max(n_dot, 0.0) * 0.25) * cov / (1.0 + dist * 2.0);
                }
            }
            if (score > best_score) {
                best_score = score;
                best_idx = idx;
            }
        }

        if (weight <= 0.0) {
            continue;
        }
        acc_l0 = acc_l0 + sample_l0.xyz * weight;
        acc_l1x = acc_l1x + lds_l1x[idx] * weight;
        acc_l1y = acc_l1y + lds_l1y[idx] * weight;
        acc_l1z = acc_l1z + lds_l1z[idx] * weight;
        acc_sky_open = acc_sky_open + lds_sky_open[idx] * weight;
        valid_weight_sum = valid_weight_sum + weight;
    }

    var irradiance = vec3f(0.0);
    var coverage = 0.0;
    var sky_open = clamp(bitcast<f32>(frame.scgi.w), 0.0, 1.0);
    if (valid_weight_sum > 1e-4) {
        let inv_w = 1.0 / valid_weight_sum;
        let l0 = acc_l0 * inv_w;
        let l1x = acc_l1x * inv_w;
        let l1y = acc_l1y * inv_w;
        let l1z = acc_l1z * inv_w;
        irradiance = max(scgi_evaluate(l0, l1x, l1y, l1z, shading_normal), vec3f(0.0));
        coverage = clamp(valid_weight_sum / attempted_weight, 0.0, 1.0);
        sky_open = clamp(acc_sky_open * inv_w, 0.0, 1.0);
    } else if (attempted_weight <= 1e-4 && best_score > 0.0) {
        let bl0 = lds_l0[best_idx];
        irradiance = max(
            scgi_evaluate(bl0.xyz, lds_l1x[best_idx], lds_l1y[best_idx], lds_l1z[best_idx], shading_normal),
            vec3f(0.0),
        );
        coverage = clamp(bl0.w, 0.0, 1.0);
        sky_open = clamp(lds_sky_open[best_idx], 0.0, 1.0);
    }
    textureStore(scgi_irradiance_out, pixel, vec4f(irradiance, coverage));
    textureStore(scgi_sky_open_out, pixel, vec4f(sky_open, 0.0, 0.0, 0.0));
}
