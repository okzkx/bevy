// 阴影几何平面法线重建公共片段（纯函数，无全局 binding）：
// 用相邻像素最小深度差单侧导数重建当前像素的干净几何平面法线，剥离法线贴图高频凹凸，
// 供 screen_shadow、screen_shadow_rt 与 shadow_denoise 共用，消除平地自遮蔽条纹并守住锐边。
// #import core/frame

fn shadow_geom_normal(
    depth_tex: texture_2d<f32>,
    pixel: vec2<i32>,
    dims: vec2<i32>,
    center_pos: vec3f,
    center_d: f32,
    fallback_n: vec3f,
    inv_vp: mat4x4f,
    cam_pos: vec3f,
) -> vec3f {
    let max_px = dims - vec2<i32>(1);
    let inv_dims = vec2f(1.0) / max(vec2f(dims), vec2f(1.0));
    let max_dd = max(center_d * 0.02, 1e-6);

    let px_l = clamp(pixel + vec2<i32>(-1, 0), vec2<i32>(0), max_px);
    let px_r = clamp(pixel + vec2<i32>(1, 0), vec2<i32>(0), max_px);
    let px_u = clamp(pixel + vec2<i32>(0, -1), vec2<i32>(0), max_px);
    let px_d = clamp(pixel + vec2<i32>(0, 1), vec2<i32>(0), max_px);

    let dl = textureLoad(depth_tex, px_l, 0).r;
    let dr = textureLoad(depth_tex, px_r, 0).r;
    let du = textureLoad(depth_tex, px_u, 0).r;
    let dd = textureLoad(depth_tex, px_d, 0).r;

    let err_l = select(1e9, abs(dl - center_d), dl > 0.0 && px_l.x != pixel.x);
    let err_r = select(1e9, abs(dr - center_d), dr > 0.0 && px_r.x != pixel.x);
    let err_u = select(1e9, abs(du - center_d), du > 0.0 && px_u.y != pixel.y);
    let err_d = select(1e9, abs(dd - center_d), dd > 0.0 && px_d.y != pixel.y);

    if (min(err_l, err_r) > max_dd || min(err_u, err_d) > max_dd) {
        return fallback_n;
    }

    let use_r = err_r <= err_l;
    let hx = select(px_l, px_r, use_r);
    let hd = select(dl, dr, use_r);
    let hp = world_from_depth((vec2f(hx) + vec2f(0.5)) * inv_dims, hd, inv_vp);
    let dx = select(center_pos - hp, hp - center_pos, use_r);

    let use_d = err_d <= err_u;
    let vy = select(px_u, px_d, use_d);
    let vd = select(du, dd, use_d);
    let vp = world_from_depth((vec2f(vy) + vec2f(0.5)) * inv_dims, vd, inv_vp);
    let dy = select(center_pos - vp, vp - center_pos, use_d);

    let raw_n = cross(dy, dx);
    let len2 = dot(raw_n, raw_n);
    if (!(len2 > 1e-18)) {
        return fallback_n;
    }
    var gn = raw_n * inverseSqrt(len2);
    if (dot(gn, cam_pos - center_pos) < 0.0) {
        gn = -gn;
    }
    if (dot(gn, fallback_n) < 0.25) {
        return fallback_n;
    }
    return gn;
}
