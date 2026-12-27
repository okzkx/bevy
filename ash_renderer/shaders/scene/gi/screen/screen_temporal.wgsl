// 1/4 分辨率 SVGF-lite 屏幕时域重投影 + 3×3 邻域方差钳位（2D 8×8 workgroup）：
// - 消费 screen_gather 的原始 1/4 查表输出（in）与上一帧时域稳像历史（hist），写入本帧持久历史（out）；
// - 置于空间去噪之前，保证历史纹理始终保持锐利、零跨帧空间模糊累积；
// - 用 gi.prev_view_proj 重投影结合上一帧 FP32 世界坐标与法线（prev_guide）做严格反遮挡拒止，
//   并用 3×3 同表面邻域 1.5σ 色彩盒钳位历史，消除动态物体/光照切换拖影同时压平低样本闪烁。
// #import core/frame
// #import gi/cell
// #import gi/compression

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(9) var<uniform> gi: GiUniforms;
@group(2) @binding(0) var in_l0: texture_2d<f32>;
@group(2) @binding(1) var in_l1x: texture_2d<f32>;
@group(2) @binding(2) var in_l1y: texture_2d<f32>;
@group(2) @binding(3) var in_l1z: texture_2d<f32>;
@group(2) @binding(4) var out_l0: texture_storage_2d<rgba16float, write>;
@group(2) @binding(5) var out_l1x: texture_storage_2d<rgba8unorm, write>;
@group(2) @binding(6) var out_l1y: texture_storage_2d<rgba8unorm, write>;
@group(2) @binding(7) var out_l1z: texture_storage_2d<rgba8unorm, write>;
@group(2) @binding(8) var hist_l0: texture_2d<f32>;
@group(2) @binding(9) var hist_l1x: texture_2d<f32>;
@group(2) @binding(10) var hist_l1y: texture_2d<f32>;
@group(2) @binding(11) var hist_l1z: texture_2d<f32>;
@group(2) @binding(12) var guide_pos: texture_storage_2d<rgba32float, read>;
@group(2) @binding(13) var guide_norm: texture_storage_2d<rgba16float, read>;
@group(2) @binding(14) var prev_guide_pos: texture_2d<f32>;
@group(2) @binding(15) var prev_guide_norm: texture_2d<f32>;

struct PushScreenTemporal {
    low_w: u32,
    low_h: u32,
    history_valid: u32,
    frame_index: u32,
    alpha: f32,
    reserved: u32,
}
var<immediate> push: PushScreenTemporal;

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= push.low_w || gid.y >= push.low_h) {
        return;
    }
    let coord = vec2i(gid.xy);
    let curr_l0 = textureLoad(in_l0, coord, 0);
    let curr_l1x = textureLoad(in_l1x, coord, 0);
    let curr_l1y = textureLoad(in_l1y, coord, 0);
    let curr_l1z = textureLoad(in_l1z, coord, 0);

    let g_pos = textureLoad(guide_pos, coord);
    let g_norm = textureLoad(guide_norm, coord);
    if (push.history_valid == 0u || !(g_pos.w > 0.0) || !(curr_l0.w > 0.0)) {
        textureStore(out_l0, coord, curr_l0);
        textureStore(out_l1x, coord, curr_l1x);
        textureStore(out_l1y, coord, curr_l1y);
        textureStore(out_l1z, coord, curr_l1z);
        return;
    }

    let pos = g_pos.xyz;
    let norm = g_norm.xyz;
    let cam_dist = length(frame.camera_pos.xyz - pos);
    let low_dims = vec2i(i32(push.low_w), i32(push.low_h));

    // 重投影到上一帧 1/4 屏幕坐标。
    let clip = gi.prev_view_proj * vec4f(pos, 1.0);
    if (clip.w <= 1e-4) {
        textureStore(out_l0, coord, curr_l0);
        textureStore(out_l1x, coord, curr_l1x);
        textureStore(out_l1y, coord, curr_l1y);
        textureStore(out_l1z, coord, curr_l1z);
        return;
    }
    let ndc = clip.xyz / clip.w;
    let prev_uv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (prev_uv.x < 0.0 || prev_uv.y < 0.0 || prev_uv.x >= 1.0 || prev_uv.y >= 1.0 || ndc.z <= 0.0) {
        textureStore(out_l0, coord, curr_l0);
        textureStore(out_l1x, coord, curr_l1x);
        textureStore(out_l1y, coord, curr_l1y);
        textureStore(out_l1z, coord, curr_l1z);
        return;
    }

    // 2×2 双线性重投影（对齐 screen_guide 的 (1,1) 代表点中心 4*low + 1.5 → 偏置 0.375）
    // + 世界空间平面距离与法线双重反遮挡校验。
    let prev_f = prev_uv * vec2f(f32(push.low_w), f32(push.low_h)) - vec2f(0.375);
    let base = vec2i(floor(prev_f));
    let frac = clamp(prev_f - vec2f(base), vec2f(0.0), vec2f(1.0));
    let offs = array<vec2i, 4>(vec2i(0, 0), vec2i(1, 0), vec2i(0, 1), vec2i(1, 1));
    let bweights = array<f32, 4>(
        (1.0 - frac.x) * (1.0 - frac.y),
        frac.x * (1.0 - frac.y),
        (1.0 - frac.x) * frac.y,
        frac.x * frac.y,
    );
    let max_plane = max(cam_dist * 0.025, 0.08);
    let max_dist_sq = max(cam_dist * 0.12, 0.5) * max(cam_dist * 0.12, 0.5);

    var h_l0 = vec3f(0.0);
    var h_l1x = vec3f(0.0);
    var h_l1y = vec3f(0.0);
    var h_l1z = vec3f(0.0);
    var h_sky_open = 0.0;
    var h_weight = 0.0;
    for (var i = 0u; i < 4u; i = i + 1u) {
        let tc = clamp(base + offs[i], vec2i(0), low_dims - vec2i(1));
        let pg_pos = textureLoad(prev_guide_pos, tc, 0);
        if (!(pg_pos.w > 0.0)) {
            continue;
        }
        let hl0 = textureLoad(hist_l0, tc, 0);
        if (!(hl0.w > 0.001)) {
            continue;
        }
        let pg_norm = textureLoad(prev_guide_norm, tc, 0).xyz;
        if (dot(norm, pg_norm) < 0.80) {
            continue;
        }
        let delta = pg_pos.xyz - pos;
        let plane = max(abs(dot(delta, norm)), abs(dot(delta, pg_norm)));
        if (plane > max_plane || dot(delta, delta) > max_dist_sq) {
            continue;
        }
        let w = bweights[i] * clamp(hl0.w, 0.0, 1.0);
        if (w <= 0.0) {
            continue;
        }
        let hl1x_tex = textureLoad(hist_l1x, tc, 0);
        let hl1x = hl1x_tex.xyz;
        let hl1y = textureLoad(hist_l1y, tc, 0).xyz;
        let hl1z = textureLoad(hist_l1z, tc, 0).xyz;
        h_l0 = h_l0 + hl0.xyz * w;
        h_l1x = h_l1x + l1_decode_rgb(hl1x, hl0.xyz) * w;
        h_l1y = h_l1y + l1_decode_rgb(hl1y, hl0.xyz) * w;
        h_l1z = h_l1z + l1_decode_rgb(hl1z, hl0.xyz) * w;
        h_sky_open = h_sky_open + clamp(hl1x_tex.a, 0.0, 1.0) * w;
        h_weight = h_weight + w;
    }

    if (h_weight <= 1e-4) {
        textureStore(out_l0, coord, curr_l0);
        textureStore(out_l1x, coord, curr_l1x);
        textureStore(out_l1y, coord, curr_l1y);
        textureStore(out_l1z, coord, curr_l1z);
        return;
    }

    h_l0 = h_l0 / h_weight;
    h_l1x = h_l1x / h_weight;
    h_l1y = h_l1y / h_weight;
    h_l1z = h_l1z / h_weight;
    h_sky_open = clamp(h_sky_open / h_weight, 0.0, 1.0);

    // 3×3 同表面邻域一二阶矩 → 1.5σ 方差盒钳位历史（保低噪同时消灭动态残影）。
    var m1 = curr_l0.xyz;
    var m2 = curr_l0.xyz * curr_l0.xyz;
    var n_valid = 1.0;
    let nb_plane = max(cam_dist * 0.03, 0.15);
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            if (dx == 0 && dy == 0) {
                continue;
            }
            let nc = coord + vec2i(dx, dy);
            if (nc.x < 0 || nc.y < 0 || nc.x >= low_dims.x || nc.y >= low_dims.y) {
                continue;
            }
            let ng_pos = textureLoad(guide_pos, nc);
            if (!(ng_pos.w > 0.0)) {
                continue;
            }
            let nl0 = textureLoad(in_l0, nc, 0);
            if (!(nl0.w > 0.001)) {
                continue;
            }
            let ng_norm = textureLoad(guide_norm, nc).xyz;
            if (dot(norm, ng_norm) < 0.75) {
                continue;
            }
            let d = ng_pos.xyz - pos;
            if (max(abs(dot(d, norm)), abs(dot(d, ng_norm))) > nb_plane) {
                continue;
            }
            m1 = m1 + nl0.xyz;
            m2 = m2 + nl0.xyz * nl0.xyz;
            n_valid = n_valid + 1.0;
        }
    }
    let mean = m1 / n_valid;
    let sigma = sqrt(max(m2 / n_valid - mean * mean, vec3f(0.0)));
    // 暗部容差按 GI_PRE_EXPOSURE 对齐物理量纲，1.5σ 收紧色彩盒抑制 1/4 屏拖影，放宽 l1_scale 保方向对比。
    let pad = max(mean * 0.05, vec3f(1e-4 * GI_PRE_EXPOSURE));
    let clamp_min = max(mean - sigma * 1.5 - pad, vec3f(0.0));
    let clamp_max = mean + sigma * 1.5 + pad;
    let clamped_l0 = clamp(h_l0, clamp_min, clamp_max);
    let l1_scale = clamp(clamped_l0 / max(h_l0, vec3f(1e-5 * GI_PRE_EXPOSURE)), vec3f(0.0), vec3f(2.0));
    h_l0 = clamped_l0;
    h_l1x = h_l1x * l1_scale;
    h_l1y = h_l1y * l1_scale;
    h_l1z = h_l1z * l1_scale;

    let c_l0 = curr_l0.xyz;
    let c_l1x = l1_decode_rgb(curr_l1x.xyz, c_l0);
    let c_l1y = l1_decode_rgb(curr_l1y.xyz, c_l0);
    let c_l1z = l1_decode_rgb(curr_l1z.xyz, c_l0);

    let alpha = clamp(push.alpha, 0.05, 1.0);
    let final_l0 = mix(h_l0, c_l0, alpha);
    let final_l1x = mix(h_l1x, c_l1x, alpha);
    let final_l1y = mix(h_l1y, c_l1y, alpha);
    let final_l1z = mix(h_l1z, c_l1z, alpha);
    let final_sky_open = clamp(mix(h_sky_open, clamp(curr_l1x.a, 0.0, 1.0), alpha), 0.0, 1.0);

    textureStore(out_l0, coord, vec4f(final_l0, curr_l0.w));
    textureStore(out_l1x, coord, vec4f(l1_encode_rgb(final_l1x, final_l0), final_sky_open));
    textureStore(out_l1y, coord, vec4f(l1_encode_rgb(final_l1y, final_l0), 0.0));
    textureStore(out_l1z, coord, vec4f(l1_encode_rgb(final_l1z, final_l0), 0.0));
}
