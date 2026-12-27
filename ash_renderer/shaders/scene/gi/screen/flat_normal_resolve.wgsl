// 全分辨率 9-tap 二阶 NDC 线性外推几何平法线重建（2D 8×8 workgroup）：
// - 利用透视投影下 Reverse-Z 深度沿屏幕轴对平面严格仿射的性质（2·d(±1) − d(±2) == d(0)），
//   对水平/垂直各取外推误差更小的一侧做单边差分，彻底保护轮廓边、掠射长走廊与矮台阶不退回法线贴图；
// - 仅当某轴两侧均无合法邻域（如 1px 孤立细丝/叶片）或叉积退化时回退翻正后的 G-buffer 着色法线；
// - 输出至帧槽专属全分辨率 RGBA8_SNORM 共享图，供 patch_alloc / screen_guide / upsample / patch_view 一次直读。
// #import core/frame
// #import core/math
// #import gi/compression

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(17) var flat_normal_out: texture_storage_2d<rgba8snorm, write>;

struct PushFlatNormal {
    full_w: u32,
    full_h: u32,
}
var<immediate> push: PushFlatNormal;

fn load_depth_checked(coord: vec2i, dims: vec2i) -> f32 {
    if (coord.x < 0 || coord.y < 0 || coord.x >= dims.x || coord.y >= dims.y) {
        return 0.0;
    }
    return textureLoad(depth_tex, coord, 0).r;
}

// 计算单侧二阶 NDC 外推误差：d1 为天空或越界返回极大惩罚；缺 d2 时以一阶差加微惩罚兜底。
fn side_extrap_error(d_c: f32, d1: f32, d2: f32) -> f32 {
    if (d1 <= 0.0) {
        return 1e30;
    }
    if (d2 > 0.0) {
        return abs(2.0 * d1 - d2 - d_c);
    }
    return abs(d1 - d_c) + 1e-4 * d_c;
}

// 校验胜出侧是否属于连续几何表面（兼容极掠射共面与 2px 细台阶，拦截 1px 细丝跨背景拉伸）。
fn side_is_continuous(d_c: f32, d1: f32, err: f32) -> bool {
    if (d1 <= 0.0) {
        return false;
    }
    let second_order_ok = err <= max(d_c * 0.15, 1e-4);
    let first_order_ok = abs(d1 - d_c) <= max(d_c * 0.05, 1e-4);
    return second_order_ok || first_order_ok;
}

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= push.full_w || gid.y >= push.full_h) {
        return;
    }
    let pixel = vec2i(gid.xy);
    let dims = vec2i(i32(push.full_w), i32(push.full_h));
    let d_c = textureLoad(depth_tex, pixel, 0).r;
    if (d_c <= 0.0) {
        textureStore(flat_normal_out, pixel, vec4f(0.0));
        return;
    }

    let full_f = vec2f(f32(push.full_w), f32(push.full_h));
    let uv = (vec2f(pixel) + vec2f(0.5)) / full_f;
    let texel = vec2f(1.0) / full_f;
    let p = world_from_depth(uv, d_c, frame.inv_view_proj);

    let d_l1 = load_depth_checked(pixel + vec2i(-1, 0), dims);
    let d_l2 = load_depth_checked(pixel + vec2i(-2, 0), dims);
    let d_r1 = load_depth_checked(pixel + vec2i(1, 0), dims);
    let d_r2 = load_depth_checked(pixel + vec2i(2, 0), dims);
    let d_u1 = load_depth_checked(pixel + vec2i(0, -1), dims);
    let d_u2 = load_depth_checked(pixel + vec2i(0, -2), dims);
    let d_d1 = load_depth_checked(pixel + vec2i(0, 1), dims);
    let d_d2 = load_depth_checked(pixel + vec2i(0, 2), dims);

    let err_l = side_extrap_error(d_c, d_l1, d_l2);
    let err_r = side_extrap_error(d_c, d_r1, d_r2);
    let err_u = side_extrap_error(d_c, d_u1, d_u2);
    let err_d = side_extrap_error(d_c, d_d1, d_d2);

    let choose_r = err_r < err_l;
    let h_d1 = select(d_l1, d_r1, choose_r);
    let h_err = select(err_l, err_r, choose_r);

    let choose_d = err_d < err_u;
    let v_d1 = select(d_u1, d_d1, choose_d);
    let v_err = select(err_u, err_d, choose_d);

    var n = vec3f(0.0);
    if (side_is_continuous(d_c, h_d1, h_err) && side_is_continuous(d_c, v_d1, v_err)) {
        let p_h = world_from_depth(
            uv + vec2f(select(-texel.x, texel.x, choose_r), 0.0),
            h_d1,
            frame.inv_view_proj,
        );
        let p_v = world_from_depth(
            uv + vec2f(0.0, select(-texel.y, texel.y, choose_d)),
            v_d1,
            frame.inv_view_proj,
        );
        let t = select(p - p_h, p_h - p, choose_r);
        let b = select(p - p_v, p_v - p, choose_d);
        let cross_n = cross(t, b);
        if (dot(cross_n, cross_n) >= 1e-24) {
            n = face_forward(normalize(cross_n), frame.camera_pos.xyz - p);
        }
    }

    if (dot(n, n) < 1e-8) {
        let normal_raw = textureLoad(normal_tex, pixel, 0).xyz;
        if (dot(normal_raw, normal_raw) >= 1e-8) {
            n = scgi_face_normal(normal_raw, p, frame.camera_pos.xyz);
        }
    }

    textureStore(flat_normal_out, pixel, vec4f(n, 1.0));
}
