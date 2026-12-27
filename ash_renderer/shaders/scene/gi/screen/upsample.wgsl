// 全分辨率双边上采样 v2（2D 8×8 workgroup）：
// - 中心像素仅执行 1 次 world_from_depth，4 个 1/4 邻居直接复用 guide_pos / guide_norm，
//   将旧版每像素 25× mat4 反投影压至 1×；
// - 完整解码全彩 3×RGBA8_UNORM L1（l1x/l1y/l1z）并在着色法线方向求值辐照度；
// - 边缘双边权重坍缩时回退 2×2 中法线与平面距离最相近的有效邻居，彻底消除门窗/檐口
//   因骤然退回未遮挡 IBL 产生的亮蓝光晕。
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

struct PushUpsample {
    low_w: u32,
    low_h: u32,
    full_w: u32,
    full_h: u32,
    mode: u32,
    normal_source: u32,
}
var<immediate> push: PushUpsample;

fn low_texel_coord(low: vec2i) -> vec2i {
    return clamp(low, vec2i(0), vec2i(i32(push.low_w) - 1, i32(push.low_h) - 1));
}

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= push.full_w || gid.y >= push.full_h) {
        return;
    }
    let pixel = vec2i(gid.xy);
    let depth = textureLoad(depth_tex, pixel, 0).r;
    let normal_raw = textureLoad(normal_tex, pixel, 0).xyz;
    if (depth <= 0.0 || dot(normal_raw, normal_raw) < 1e-8) {
        textureStore(scgi_irradiance_out, pixel, vec4f(0.0));
        return;
    }
    let uv = (vec2f(pixel) + vec2f(0.5)) / vec2f(f32(push.full_w), f32(push.full_h));
    let position = world_from_depth(uv, depth, frame.inv_view_proj);
    let shading_normal = scgi_face_normal(normal_raw, position, frame.camera_pos.xyz);
    // 几何双边权重直读前置 9-tap 全分辨率几何平法线，免去全屏 4× 深度反投影并避免法线贴图击穿双边权；
    // SH 辐照度求值仍使用全分辨率着色法线，保留砖缝/凹凸材质的微表面方向阴影细节。
    var guide_normal = shading_normal;
    if (push.normal_source == 0u) {
        let fn_raw = textureLoad(flat_normal_tex, pixel, 0).xyz;
        if (dot(fn_raw, fn_raw) >= 1e-8) {
            guide_normal = scgi_face_normal(fn_raw, position, frame.camera_pos.xyz);
        }
    }
    let cam_dist = length(frame.camera_pos.xyz - position);

    let low_pos = (vec2f(pixel) + vec2f(0.5)) * 0.25 - vec2f(0.5);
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
    var valid_weight_sum = 0.0;
    var attempted_weight = 0.0;

    // 边缘最近有效邻居兜底：循环中只记坐标与 L0，仅在双边权重坍缩（极少数像素）时才延迟读 L1，
    // 省掉 99% 全分辨率像素的重复 L1 纹理读取与解码。
    var best_score = 0.0;
    var best_low = vec2i(0);
    var best_l0 = vec3f(0.0);
    var best_cov = 0.0;
    let fallback_plane_limit = max(cam_dist * 0.15, 0.5);
    let fallback_dist_limit = max(cam_dist * 0.35, 1.5);
    let inv_geom_scale = 1.0 / max(cam_dist * 0.01, 1e-4);

    for (var i = 0u; i < 4u; i = i + 1u) {
        let low = low_texel_coord(base + texel_of[i]);
        let nb_gpos = textureLoad(guide_pos_in, low);
        if (!(nb_gpos.w > 0.0)) {
            continue;
        }
        let nb_norm = textureLoad(guide_norm_in, low).xyz;
        let sample_l0 = textureLoad(scgi_l0_in, low, 0);
        let cov = clamp(sample_l0.w, 0.0, 1.0);
        // 内部未命中空洞（cov == 0）直接跳过不计入 attempted_weight，只向覆盖率传递 outer_volume_fade。
        if (cov <= 0.0) {
            continue;
        }
        var geom_w = 1.0;
        if (push.mode == 0u) {
            geom_w = scgi_geometry_weight_scaled(position, guide_normal, nb_gpos.xyz, nb_norm, inv_geom_scale);
        }
        let bw = bilinear[i] * geom_w;
        attempted_weight = attempted_weight + bw;
        let weight = bw * cov;

        if (cov > 0.001) {
            let n_dot = dot(guide_normal, nb_norm);
            let delta = nb_gpos.xyz - position;
            let plane = max(abs(dot(delta, guide_normal)), abs(dot(delta, nb_norm)));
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
                best_low = low;
                best_l0 = sample_l0.xyz;
                best_cov = cov;
            }
        }

        if (weight <= 0.0) {
            continue;
        }
        let sample_l1x = textureLoad(scgi_l1x_in, low, 0).xyz;
        let sample_l1y = textureLoad(scgi_l1y_in, low, 0).xyz;
        let sample_l1z = textureLoad(scgi_l1z_in, low, 0).xyz;
        acc_l0 = acc_l0 + sample_l0.xyz * weight;
        acc_l1x = acc_l1x + l1_decode_rgb(sample_l1x, sample_l0.xyz) * weight;
        acc_l1y = acc_l1y + l1_decode_rgb(sample_l1y, sample_l0.xyz) * weight;
        acc_l1z = acc_l1z + l1_decode_rgb(sample_l1z, sample_l0.xyz) * weight;
        valid_weight_sum = valid_weight_sum + weight;
    }

    var irradiance = vec3f(0.0);
    var coverage = 0.0;
    if (valid_weight_sum > 1e-4) {
        let inv_w = 1.0 / valid_weight_sum;
        let l0 = acc_l0 * inv_w;
        let l1x = acc_l1x * inv_w;
        let l1y = acc_l1y * inv_w;
        let l1z = acc_l1z * inv_w;
        irradiance = max(scgi_evaluate(l0, l1x, l1y, l1z, shading_normal), vec3f(0.0));
        coverage = clamp(valid_weight_sum / attempted_weight, 0.0, 1.0);
    } else if (best_score > 0.0) {
        let best_l1x = l1_decode_rgb(textureLoad(scgi_l1x_in, best_low, 0).xyz, best_l0);
        let best_l1y = l1_decode_rgb(textureLoad(scgi_l1y_in, best_low, 0).xyz, best_l0);
        let best_l1z = l1_decode_rgb(textureLoad(scgi_l1z_in, best_low, 0).xyz, best_l0);
        irradiance = max(scgi_evaluate(best_l0, best_l1x, best_l1y, best_l1z, shading_normal), vec3f(0.0));
        coverage = best_cov;
    }
    textureStore(scgi_irradiance_out, pixel, vec4f(irradiance, coverage));
}
