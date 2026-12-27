// 1/4 分辨率几何引导预计算 pass（2D 8×8 workgroup）：
// 每 4×4 屏幕块一次性确定参考子像素（中心 (1,1)，天空时固定序回退首条有效不透明像素），
// 计算并落盘 FP32 世界位置+深度（guide_pos）与稳定平面法线+子像素相位（guide_norm），
// 供下游 screen_gather / screen_temporal / denoise / upsample 与下帧 patch_alloc 共用，
// 彻底消灭全分辨率 25× mat4 重复反投影与体积外 16× 盲扫。
// #import core/frame
// #import gi/cell
// #import gi/lookup
// #import gi/compression

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(12) var guide_pos_out: texture_storage_2d<rgba32float, write>;
@group(2) @binding(13) var guide_norm_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(18) var flat_normal_tex: texture_2d<f32>;

struct PushScreenGuide {
    low_w: u32,
    low_h: u32,
    full_w: u32,
    full_h: u32,
    normal_source: u32,
    reserved: u32,
}
var<immediate> push: PushScreenGuide;

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= push.low_w || gid.y >= push.low_h) {
        return;
    }
    let low = gid.xy;
    let last_pixel = vec2u(push.full_w - 1u, push.full_h - 1u);
    var guide_pixel = min(low_to_full(low, vec2u(1u, 1u)), last_pixel);
    var guide_offset = guide_pixel - low * 4u;
    var depth = textureLoad(depth_tex, vec2i(guide_pixel), 0).r;
    var normal_raw = textureLoad(normal_tex, vec2i(guide_pixel), 0).xyz;

    if (depth <= 0.0 || dot(normal_raw, normal_raw) < 1e-8) {
        depth = 0.0;
        for (var phase = 0u; phase < 16u; phase = phase + 1u) {
            let pixel = min(low_to_full(low, vec2u(phase % 4u, phase / 4u)), last_pixel);
            let d = textureLoad(depth_tex, vec2i(pixel), 0).r;
            if (d > 0.0) {
                let nr = textureLoad(normal_tex, vec2i(pixel), 0).xyz;
                if (dot(nr, nr) >= 1e-8) {
                    guide_pixel = pixel;
                    guide_offset = pixel - low * 4u;
                    depth = d;
                    normal_raw = nr;
                    break;
                }
            }
        }
    }

    let coord = vec2i(low);
    if (depth <= 0.0) {
        textureStore(guide_pos_out, coord, vec4f(0.0));
        textureStore(guide_norm_out, coord, vec4f(0.0));
        return;
    }

    let full = vec2f(f32(push.full_w), f32(push.full_h));
    let uv = (vec2f(guide_pixel) + vec2f(0.5)) / full;
    let p = world_from_depth(uv, depth, frame.inv_view_proj);
    var n: vec3f;
    if (push.normal_source == 1u) {
        n = scgi_face_normal(normal_raw, p, frame.camera_pos.xyz);
    } else {
        let fn_raw = textureLoad(flat_normal_tex, vec2i(guide_pixel), 0).xyz;
        n = select(
            scgi_face_normal(normal_raw, p, frame.camera_pos.xyz),
            scgi_face_normal(fn_raw, p, frame.camera_pos.xyz),
            dot(fn_raw, fn_raw) >= 1e-8,
        );
    }
    let guide_phase = f32(guide_offset.y * 4u + guide_offset.x) / 15.0;
    textureStore(guide_pos_out, coord, vec4f(p, depth));
    textureStore(guide_norm_out, coord, vec4f(n, guide_phase));
}
