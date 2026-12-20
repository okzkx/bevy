// 两遍分离式几何平面法线双边阴影去噪 Pass（水平 fs_denoise_h → 垂直 fs_denoise_v）：
// - 9-tap 分离高斯核（半径 ±4 px，两遍覆盖 9×9 等效窗口仅需 18 次纹理读，低耗时压平宽半影蓝噪声与 2~4 spp RT 软影噪点）；
// - 中心像素重建干净几何平面法线并按 3D 切平面距离 `|dot(tap_pos - center_pos, center_gn)|` 阻断跨墙/路沿/树干糊边，
//   同时在掠射角平地上 `plane_dist ≈ 0` 保持充分平滑，不吃法线贴图高频凹凸噪音。
// #import core/fullscreen
// #import core/frame
// #import lighting/shadow_geom

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var raw_shadow_mask: texture_2d<f32>;

const DENOISE_WEIGHTS = array<f32, 9>(
    0.06, 0.14, 0.28, 0.55, 1.00, 0.55, 0.28, 0.14, 0.06,
);

fn denoise_axis(in: VsOut, axis: vec2<i32>) -> vec4f {
    let dims = vec2<i32>(vec2u(textureDimensions(raw_shadow_mask)));
    let max_px = dims - vec2<i32>(1);
    let inv_dims = vec2f(1.0) / max(vec2f(dims), vec2f(1.0));
    let center = clamp(vec2<i32>(i32(in.clip.x), i32(in.clip.y)), vec2<i32>(0), max_px);
    let center_d = textureLoad(depth_tex, center, 0).r;
    let center_v = textureLoad(raw_shadow_mask, center, 0).r;
    if (center_d <= 0.0) {
        return vec4f(center_v, 0.0, 0.0, 1.0);
    }

    let n_raw = textureLoad(normal_tex, center, 0).xyz;
    let n_len = length(n_raw);
    let center_sn = select(vec3f(0.0, 1.0, 0.0), n_raw / max(n_len, 1e-6), n_len > 1e-5);
    let center_uv = (vec2f(center) + vec2f(0.5)) * inv_dims;
    let center_pos = world_from_depth(center_uv, center_d, frame.inv_view_proj);
    let center_gn = shadow_geom_normal(
        depth_tex,
        center,
        dims,
        center_pos,
        center_d,
        center_sn,
        frame.inv_view_proj,
        frame.camera_pos.xyz,
    );
    let cam_dist = length(frame.camera_pos.xyz - center_pos);
    let inv_plane_sigma = 1.0 / max(cam_dist * 0.015, 0.012);

    var sum = center_v;
    var wsum = 1.0;
    for (var idx = 0; idx < 9; idx = idx + 1) {
        let k = idx - 4;
        if (k == 0) {
            continue;
        }
        let p = clamp(center + axis * k, vec2<i32>(0), max_px);
        let d = textureLoad(depth_tex, p, 0).r;
        if (d <= 0.0) {
            continue;
        }
        let tap_uv = (vec2f(p) + vec2f(0.5)) * inv_dims;
        let tap_pos = world_from_depth(tap_uv, d, frame.inv_view_proj);
        let plane_dist = abs(dot(tap_pos - center_pos, center_gn));
        let w_plane = exp(-plane_dist * inv_plane_sigma);

        let tn_raw = textureLoad(normal_tex, p, 0).xyz;
        let tn_len = length(tn_raw);
        let tap_n = select(center_gn, tn_raw / max(tn_len, 1e-6), tn_len > 1e-5);
        // 粗粒度法线门槛：放行法线贴图微凹凸（<=56° 权 1.0），坚决阻断 90° 墙角跨面糊影
        let w_norm = smoothstep(0.15, 0.55, dot(tap_n, center_gn));

        let w = DENOISE_WEIGHTS[idx] * w_plane * w_norm;
        if (w > 1e-4) {
            sum = sum + textureLoad(raw_shadow_mask, p, 0).r * w;
            wsum = wsum + w;
        }
    }
    return vec4f(clamp(sum / max(wsum, 1e-5), 0.0, 1.0), 0.0, 0.0, 1.0);
}

@fragment
fn fs_denoise_h(in: VsOut) -> @location(0) vec4f {
    return denoise_axis(in, vec2<i32>(1, 0));
}

@fragment
fn fs_denoise_v(in: VsOut) -> @location(0) vec4f {
    return denoise_axis(in, vec2<i32>(0, 1));
}
