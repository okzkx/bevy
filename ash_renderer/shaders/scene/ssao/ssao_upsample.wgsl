// 半分辨率 AO → 全分辨率 AO：2×2 象限双边上采样。
//
// 每个全分辨率像素取其落在的半分辨率 2×2 邻域，权重 = 双线性权重 × 深度相似权重。
// 深度相似按线性视深差（米）计算：跨到前/后景或天空的邻居被压低/归零，防止几何边缘
// 抹平成 2×2 块或发生跨深度渗边。
//
// 视深按逆投影矩阵第 4 行点积取倒数计算：`view_depth = 1 / dot(row3(inv_view_proj), vec4(ndc, 1))`，
// 省去「完整 mat4 反投影到世界再乘 view_proj」的每像素 5 次矩阵乘。
// #import core/frame

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var ao_half_tex: texture_storage_2d<r32float, read>;
@group(2) @binding(1) var ao_full: texture_storage_2d<r32float, write>;

struct PushUpsample {
    full_w: u32,
    full_h: u32,
    sigma: f32,
    pad: u32,
}

var<immediate> push: PushUpsample;

// 等价反投影线性视深（米）：M * (M^-1 * c_ndc / (M^-1 * c_ndc).w) 的 .w 恰为 1 / dot(row3(inv_view_proj), c_ndc)。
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
    let full = vec2u(push.full_w, push.full_h);
    let half = vec2u((push.full_w + 1u) / 2u, (push.full_h + 1u) / 2u);
    if (gid.x >= full.x || gid.y >= full.y) {
        return;
    }
    let half_max = vec2i(half) - vec2i(1);
    let p = vec2i(gid.xy);
    let center_depth = textureLoad(depth_tex, p, 0).r;
    if (center_depth <= 1e-6) {
        textureStore(ao_full, p, vec4f(1.0, 0.0, 0.0, 0.0));
        return;
    }
    let inv_row3 = vec4f(
        frame.inv_view_proj[0].w,
        frame.inv_view_proj[1].w,
        frame.inv_view_proj[2].w,
        frame.inv_view_proj[3].w,
    );
    let inv_full_2 = vec2f(2.0 / f32(push.full_w), 2.0 / f32(push.full_h));
    let center_vd = view_depth(inv_row3, inv_full_2, vec2f(p) + vec2f(0.5), center_depth);
    // 该像素中心落在半分辨率网格的哪个 2×2 象限（低分辨率像素中心 + 小数部分）。
    let low_center = (vec2f(p) + vec2f(0.5)) * 0.5 - vec2f(0.5);
    let low_floor = floor(low_center);
    let base = vec2i(low_floor);
    let frac = low_center - low_floor;
    let inv_sigma2 = 1.0 / (2.0 * push.sigma * push.sigma);

    var sum = 0.0;
    var weight_sum = 0.0;
    for (var j: i32 = 0; j < 2; j = j + 1) {
        for (var i: i32 = 0; i < 2; i = i + 1) {
            let coord = clamp(base + vec2i(j, i), vec2i(0), half_max);
            let sd = textureLoad(depth_tex, coord * 2, 0).r;
            if (sd <= 1e-6) {
                continue;
            }
            let bilinear = select(1.0 - frac.x, frac.x, j == 1)
                * select(1.0 - frac.y, frac.y, i == 1);
            let delta = view_depth(inv_row3, inv_full_2, vec2f(coord * 2) + vec2f(0.5), sd) - center_vd;
            let w = bilinear * exp(-delta * delta * inv_sigma2);
            sum = sum + textureLoad(ao_half_tex, coord).r * w;
            weight_sum = weight_sum + w;
        }
    }

    var ao = 1.0;
    if (weight_sum > 1e-6) {
        ao = sum / weight_sum;
    } else {
        // 4 个邻居都跨到别的表面或天空（细柱/边缘）：退回最近的半分辨率纹素。
        let nearest = clamp(vec2i(low_center + vec2f(0.5)), vec2i(0), half_max);
        ao = textureLoad(ao_half_tex, nearest).r;
    }
    textureStore(ao_full, p, vec4f(ao, 0.0, 0.0, 0.0));
}
