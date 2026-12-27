// 半分辨率 SSAO 双边空间去噪：读原始半分辨率 AO（b0）与 G-buffer 深度/法线，
// 执行 5×5 深度 + 法线双边平滑并写至去噪半分辨率 AO（b2），消除 4 方向 IGN 对角线噪点，
// 同时沿深度悬崖与 90° 墙角锐利停边，保留家具与墙根接触影。
// #import core/frame
// #import core/math

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var ao_half_in: texture_storage_2d<r32float, read>;
@group(2) @binding(2) var ao_half_out: texture_storage_2d<r32float, write>;

struct PushDenoise {
    full_w: u32,
    full_h: u32,
    sigma: f32,
    pad: u32,
}

var<immediate> push: PushDenoise;

fn view_depth(inv_row3: vec4f, inv_full_2: vec2f, pixel: vec2f, depth: f32) -> f32 {
    let ndc = vec4f(
        pixel.x * inv_full_2.x - 1.0,
        1.0 - pixel.y * inv_full_2.y,
        depth,
        1.0,
    );
    return 1.0 / max(dot(inv_row3, ndc), 1e-7);
}

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let half = vec2u((push.full_w + 1u) / 2u, (push.full_h + 1u) / 2u);
    if (gid.x >= half.x || gid.y >= half.y) {
        return;
    }
    let hcoord = vec2i(gid.xy);
    let half_max = vec2i(half) - vec2i(1);
    let center_pix = hcoord * 2;
    let center_depth = textureLoad(depth_tex, center_pix, 0).r;
    if (center_depth <= 1e-6) {
        textureStore(ao_half_out, hcoord, vec4f(1.0, 0.0, 0.0, 0.0));
        return;
    }

    let inv_row3 = vec4f(
        frame.inv_view_proj[0].w,
        frame.inv_view_proj[1].w,
        frame.inv_view_proj[2].w,
        frame.inv_view_proj[3].w,
    );
    let inv_full_2 = vec2f(2.0 / f32(push.full_w), 2.0 / f32(push.full_h));
    let center_vd = view_depth(inv_row3, inv_full_2, vec2f(center_pix) + vec2f(0.5), center_depth);
    let center_n = safe_normalize(
        textureLoad(normal_tex, center_pix, 0).xyz,
        vec3f(0.0, 1.0, 0.0),
    );
    let sigma = max(push.sigma, center_vd * 0.025);
    let inv_sigma2 = 1.0 / max(2.0 * sigma * sigma, 1e-6);
    let g_lut = array<f32, 3>(1.0, 0.72, 0.28);

    var sum = 0.0;
    var weight_sum = 0.0;
    for (var dy: i32 = -2; dy <= 2; dy = dy + 1) {
        let wy = g_lut[u32(abs(dy))];
        for (var dx: i32 = -2; dx <= 2; dx = dx + 1) {
            let nc = clamp(hcoord + vec2i(dx, dy), vec2i(0), half_max);
            let npix = nc * 2;
            let nd = textureLoad(depth_tex, npix, 0).r;
            if (nd <= 1e-6) {
                continue;
            }
            var w = g_lut[u32(abs(dx))] * wy;
            if (dx != 0 || dy != 0) {
                let nb_vd = view_depth(inv_row3, inv_full_2, vec2f(npix) + vec2f(0.5), nd);
                let delta = nb_vd - center_vd;
                let dw = exp(-delta * delta * inv_sigma2);
                let nb_n = safe_normalize(
                    textureLoad(normal_tex, npix, 0).xyz,
                    center_n,
                );
                let ndot = max(dot(center_n, nb_n), 0.0);
                let n2 = ndot * ndot;
                let nw = n2 * n2;
                w = w * dw * nw;
            }
            if (w <= 1e-5) {
                continue;
            }
            sum = sum + textureLoad(ao_half_in, nc).r * w;
            weight_sum = weight_sum + w;
        }
    }

    var ao = textureLoad(ao_half_in, hcoord).r;
    if (weight_sum > 1e-5) {
        ao = sum / weight_sum;
    }
    textureStore(ao_half_out, hcoord, vec4f(ao, 0.0, 0.0, 0.0));
}
