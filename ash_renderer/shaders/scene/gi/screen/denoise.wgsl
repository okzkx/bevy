// 1/4 屏幕 À-Trous 双边去噪（2D 8×8 workgroup）：
// - 直接读取 screen_guide 预计算的 FP32 世界位置与 9-tap 几何平法线，零 G-buffer 读取与零 mat4 乘法；
// - 全彩 3×RGBA8_UNORM L1 先按各自像素 L0 解码成 RGB 向量再按双边权重加权，避免跨色域失真；
// - 严格区分体积外 0.0（早退并参与外缘淡出）与体积内未命中 -1.0（跳过 attempted_weight 防暗室漏天光）。
// #import core/frame
// #import gi/cell
// #import gi/compression

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var scgi_l0_in: texture_2d<f32>;
@group(1) @binding(1) var scgi_l1x_in: texture_2d<f32>;
@group(1) @binding(2) var scgi_l1y_in: texture_2d<f32>;
@group(1) @binding(3) var scgi_l1z_in: texture_2d<f32>;
@group(1) @binding(4) var scgi_l0_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(5) var scgi_l1x_out: texture_storage_2d<rgba8unorm, write>;
@group(1) @binding(6) var scgi_l1y_out: texture_storage_2d<rgba8unorm, write>;
@group(1) @binding(7) var scgi_l1z_out: texture_storage_2d<rgba8unorm, write>;
@group(1) @binding(12) var guide_pos_in: texture_storage_2d<rgba32float, read>;
@group(1) @binding(13) var guide_norm_in: texture_storage_2d<rgba16float, read>;

struct PushDenoise {
    low_w: u32,
    low_h: u32,
    full_w: u32,
    full_h: u32,
    step: u32,
    reserved: u32,
}
var<immediate> push: PushDenoise;

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= push.low_w || gid.y >= push.low_h) {
        return;
    }
    let low = vec2i(gid.xy);
    let center_gpos = textureLoad(guide_pos_in, low);
    let center_l0 = textureLoad(scgi_l0_in, low, 0);
    // 天空或体积外像素（center_l0.w == 0.0）立即写零早退，禁止 À-Trous 将体积内辐照度向外膨胀。
    if (!(center_gpos.w > 0.0) || center_l0.w == 0.0) {
        textureStore(scgi_l0_out, low, vec4f(0.0));
        textureStore(scgi_l1x_out, low, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        textureStore(scgi_l1y_out, low, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        textureStore(scgi_l1z_out, low, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        return;
    }
    let center_gnorm = textureLoad(guide_norm_in, low);

    let center_position = center_gpos.xyz;
    let center_normal = center_gnorm.xyz;
    let inv_geom_scale = 1.0 / max(length(frame.camera_pos.xyz - center_position) * 0.01, 1e-4);
    var acc_l0 = vec3f(0.0);
    var acc_l1x = vec3f(0.0);
    var acc_l1y = vec3f(0.0);
    var acc_l1z = vec3f(0.0);
    var acc_sky_open = 0.0;
    var valid_weight_sum = 0.0;
    var attempted_weight = 0.0;
    let step = i32(max(push.step, 1u));
    let low_dims = vec2i(i32(push.low_w), i32(push.low_h));
    // 3×3 紧凑高斯核（1.0 / 0.5 / 0.25），抑制近景建筑细线脚过糊。
    let gauss_lut = array<f32, 3>(1.0, 0.5, 0.25);

    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let coord = low + vec2i(dx, dy) * step;
            if (coord.x < 0 || coord.y < 0 || coord.x >= low_dims.x || coord.y >= low_dims.y) {
                continue;
            }
            var geometry_weight = 1.0;
            if (dx != 0 || dy != 0) {
                let nb_gpos = textureLoad(guide_pos_in, coord);
                if (!(nb_gpos.w > 0.0)) {
                    continue;
                }
                let nb_gnorm = textureLoad(guide_norm_in, coord);
                let gauss = gauss_lut[u32(dx * dx + dy * dy)];
                geometry_weight = gauss * scgi_geometry_weight_scaled(
                    center_position,
                    center_normal,
                    nb_gpos.xyz,
                    nb_gnorm.xyz,
                    inv_geom_scale,
                );
            }
            // 仅跳过体积内查表未命中空洞（sample_l0.w < 0.0）；体积外零覆盖（0.0）正常计入 attempted_weight 维持外缘平滑淡出。
            let sample_l0 = select(textureLoad(scgi_l0_in, coord, 0), center_l0, dx == 0 && dy == 0);
            if (sample_l0.w < 0.0) {
                continue;
            }
            attempted_weight = attempted_weight + geometry_weight;
            let sample_cov = clamp(sample_l0.w, 0.0, 1.0);
            let weight = geometry_weight * sample_cov;
            if (weight <= 0.0) {
                continue;
            }
            let sample_l1x_tex = textureLoad(scgi_l1x_in, coord, 0);
            let sample_l1x = sample_l1x_tex.xyz;
            let sample_l1y = textureLoad(scgi_l1y_in, coord, 0).xyz;
            let sample_l1z = textureLoad(scgi_l1z_in, coord, 0).xyz;
            acc_l0 = acc_l0 + sample_l0.xyz * weight;
            acc_l1x = acc_l1x + l1_decode_rgb(sample_l1x, sample_l0.xyz) * weight;
            acc_l1y = acc_l1y + l1_decode_rgb(sample_l1y, sample_l0.xyz) * weight;
            acc_l1z = acc_l1z + l1_decode_rgb(sample_l1z, sample_l0.xyz) * weight;
            acc_sky_open = acc_sky_open + clamp(sample_l1x_tex.a, 0.0, 1.0) * weight;
            valid_weight_sum = valid_weight_sum + weight;
        }
    }

    var out_l0 = vec3f(0.0);
    var out_l1x = vec3f(L1_ZERO_CODE);
    var out_l1y = vec3f(L1_ZERO_CODE);
    var out_l1z = vec3f(L1_ZERO_CODE);
    var out_sky_open = 0.0;
    var coverage = select(0.0, SCGI_INTERNAL_MISS_COV, center_l0.w < 0.0);
    if (valid_weight_sum > 0.0) {
        out_l0 = acc_l0 / valid_weight_sum;
        out_l1x = l1_encode_rgb(acc_l1x / valid_weight_sum, out_l0);
        out_l1y = l1_encode_rgb(acc_l1y / valid_weight_sum, out_l0);
        out_l1z = l1_encode_rgb(acc_l1z / valid_weight_sum, out_l0);
        out_sky_open = clamp(acc_sky_open / valid_weight_sum, 0.0, 1.0);
        coverage = clamp(valid_weight_sum / attempted_weight, 0.0, 1.0);
    }
    textureStore(scgi_l0_out, low, vec4f(out_l0, coverage));
    textureStore(scgi_l1x_out, low, vec4f(out_l1x, out_sky_open));
    textureStore(scgi_l1y_out, low, vec4f(out_l1y, 0.0));
    textureStore(scgi_l1z_out, low, vec4f(out_l1z, 0.0));
}
