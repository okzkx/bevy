// 1/4 屏幕查表 v2（2D 8×8 workgroup）：
// - 直接消费 screen_guide 预计算的 FP32 世界位置与稳定平面法线，零 G-buffer 重复反投影；
// - 体积外直接写 coverage = 0 退回 IBL，彻底删除 16× 体积外盲扫循环；
// - 确定性参考查表打底（带向上粗级联回退与外缘 10% 平滑淡出），叠加沿切平面时空蓝噪声
//   微抖动采样以消除 0.5 m 体素边界马赛克；
// - 输出预曝光缩放 L0（×0.01）与全彩 RGB 3×RGBA8_UNORM L1（l1x/l1y/l1z）。
// #import core/frame
// #import gi/cell
// #import gi/lookup
// #import gi/sampling
// #import gi/compression

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<storage, read> cell_patch: array<u32>;
@group(1) @binding(2) var<storage, read> patch_geometry: array<PatchGeometry>;
@group(1) @binding(3) var<storage, read> patch_irradiance0: array<PatchIrradiance>;
@group(1) @binding(4) var<storage, read> patch_irradiance1: array<PatchIrradiance>;
@group(1) @binding(5) var<storage, read> patch_statistics: array<PatchStatistics>;
@group(1) @binding(9) var<uniform> gi: GiUniforms;
@group(1) @binding(14) var<storage, read> filtered_irradiance0: array<PatchIrradiance>;
@group(1) @binding(15) var<storage, read> filtered_irradiance1: array<PatchIrradiance>;
@group(2) @binding(4) var scgi_l0_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(5) var scgi_l1x_out: texture_storage_2d<rgba8unorm, write>;
@group(2) @binding(6) var scgi_l1y_out: texture_storage_2d<rgba8unorm, write>;
@group(2) @binding(7) var scgi_l1z_out: texture_storage_2d<rgba8unorm, write>;
@group(2) @binding(12) var guide_pos_in: texture_storage_2d<rgba32float, read>;
@group(2) @binding(13) var guide_norm_in: texture_storage_2d<rgba16float, read>;

struct PushScreenGather {
    low_w: u32,
    low_h: u32,
    full_w: u32,
    full_h: u32,
    frame_index: u32,
    normal_source: u32,
    samples: u32,
    irradiance_source: u32,
}
var<immediate> push: PushScreenGather;

struct CacheLookup {
    usable: bool,
    l0: vec3f,
    l1x: vec3f,
    l1y: vec3f,
    l1z: vec3f,
}

fn load_patch_irradiance(slot: u32) -> PatchIrradiance {
    if (push.irradiance_source == 1u) {
        return filtered_irradiance0[slot];
    }
    if (push.irradiance_source == 2u) {
        return patch_irradiance0[slot];
    }
    if (push.irradiance_source == 3u) {
        return patch_irradiance1[slot];
    }
    return filtered_irradiance1[slot];
}

// 查世界表面缓存：从 c0 起向上回退查找首个已估计（update_count ≥ 1）的 patch。
fn lookup_world_cache(p: vec3f, n: vec3f, c0: u32, res: u32, cascades: u32) -> CacheLookup {
    var out: CacheLookup;
    out.usable = false;
    out.l0 = vec3f(0.0);
    out.l1x = vec3f(0.0);
    out.l1y = vec3f(0.0);
    out.l1z = vec3f(0.0);

    var patch_slot = INVALID_PATCH;
    var found_usable = false;
    for (var c = c0; c < cascades; c = c + 1u) {
        let key = lookup_cell_key_at_cascade(p, n, c, gi.volume.x, res, gi.cascade_offsets);
        let candidate = cell_patch[key.cell];
        if (candidate != INVALID_PATCH) {
            if (patch_statistics[candidate].update_count >= 1u) {
                patch_slot = candidate;
                found_usable = true;
                break;
            }
            if (patch_slot == INVALID_PATCH) {
                patch_slot = candidate;
            }
        }
    }
    if (patch_slot == INVALID_PATCH) {
        return out;
    }
    let irr = load_patch_irradiance(patch_slot);
    out.usable = found_usable;
    out.l0 = irr.l0.xyz;
    out.l1x = irr.l1x.xyz;
    out.l1y = irr.l1y.xyz;
    out.l1z = irr.l1z.xyz;
    return out;
}

struct CornerLookup {
    weight: f32,
    l0: vec3f,
    l1x: vec3f,
    l1y: vec3f,
    l1z: vec3f,
}

// 同平面四邻角体素查表：按目标级联（越界时回退粗级联）查已估计 patch，并校验法线点积 ≥ 0.80
// 与对称切平面距离 ≤ 0.35·voxel，确保平滑双线性插值不跨墙、不跨柱漏光。
fn lookup_coplanar_corner(
    tap_pos: vec3f,
    ref_pos: vec3f,
    ref_norm: vec3f,
    voxel: f32,
    c0: u32,
    res: u32,
    cascades: u32,
) -> CornerLookup {
    var out: CornerLookup;
    out.weight = 0.0;
    out.l0 = vec3f(0.0);
    out.l1x = vec3f(0.0);
    out.l1y = vec3f(0.0);
    out.l1z = vec3f(0.0);

    var start_c = c0;
    if (!is_inside_cascade(gi.target_pos.xyz, tap_pos, voxel, res)) {
        start_c = resolve_cascade(gi.target_pos.xyz, tap_pos, gi.volume.x, res, cascades);
        if (start_c == INVALID_PATCH) {
            return out;
        }
    }

    var patch_slot = INVALID_PATCH;
    for (var c = start_c; c < cascades; c = c + 1u) {
        let key = lookup_cell_key_at_cascade(tap_pos, ref_norm, c, gi.volume.x, res, gi.cascade_offsets);
        let candidate = cell_patch[key.cell];
        if (candidate != INVALID_PATCH && patch_statistics[candidate].update_count >= 1u) {
            patch_slot = candidate;
            break;
        }
    }
    if (patch_slot == INVALID_PATCH) {
        return out;
    }

    let n_geo = patch_geometry[patch_slot];
    let n_raw = n_geo.normal.xyz;
    let n_len = length(n_raw);
    if (n_len <= 0.0) {
        return out;
    }
    let n_norm = n_raw / n_len;
    let n_dot = dot(ref_norm, n_norm);
    if (n_dot < 0.80) {
        return out;
    }
    let delta = n_geo.position.xyz - ref_pos;
    let plane_dist = max(abs(dot(delta, ref_norm)), abs(dot(delta, n_norm)));
    if (plane_dist > voxel * 0.35) {
        return out;
    }

    let nd2 = n_dot * n_dot;
    let geom_w = (nd2 * nd2) * exp(-plane_dist / max(voxel * 0.20, 1e-3));
    if (geom_w <= 1e-4) {
        return out;
    }

    let irr = load_patch_irradiance(patch_slot);
    out.weight = geom_w;
    out.l0 = irr.l0.xyz;
    out.l1x = irr.l1x.xyz;
    out.l1y = irr.l1y.xyz;
    out.l1z = irr.l1z.xyz;
    return out;
}

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= push.low_w || gid.y >= push.low_h) {
        return;
    }
    let coord = vec2i(gid.xy);
    let g_pos = textureLoad(guide_pos_in, coord);
    let g_norm = textureLoad(guide_norm_in, coord);
    let guide_phase = g_norm.w;
    if (!(g_pos.w > 0.0)) {
        textureStore(scgi_l0_out, coord, vec4f(0.0));
        textureStore(scgi_l1x_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, guide_phase));
        textureStore(scgi_l1y_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        textureStore(scgi_l1z_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        return;
    }

    let ref_pos = g_pos.xyz;
    let ref_norm = g_norm.xyz;
    let res = u32(gi.volume.y);
    let cascades = u32(gi.volume.z);
    let dither = gi_ign(vec2f(gid.xy), push.frame_index);
    let c0 = resolve_cascade_dithered(gi.target_pos.xyz, ref_pos, gi.volume.x, res, cascades, dither);
    if (c0 == INVALID_PATCH) {
        textureStore(scgi_l0_out, coord, vec4f(0.0));
        textureStore(scgi_l1x_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, guide_phase));
        textureStore(scgi_l1y_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        textureStore(scgi_l1z_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        return;
    }

    let reference = lookup_world_cache(ref_pos, ref_norm, c0, res, cascades);
    let edge_fade = outer_volume_fade(gi.target_pos.xyz, ref_pos, gi.volume.x, res, cascades);
    let coverage = select(0.0, edge_fade, reference.usable);
    if (!reference.usable) {
        textureStore(scgi_l0_out, coord, vec4f(0.0));
        textureStore(scgi_l1x_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, guide_phase));
        textureStore(scgi_l1y_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        textureStore(scgi_l1z_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
        return;
    }

    var out_l0 = reference.l0;
    var out_l1x_raw = reference.l1x;
    var out_l1y_raw = reference.l1y;
    var out_l1z_raw = reference.l1z;

    // 确定性同平面 4 邻角双线性体素插值：按表面主法线正交双世界轴对齐体素中心并投影回切平面，
    // 彻底抹除体素格子马赛克且零跨帧抖动；samples == 1 时直返 reference 保留 A/B 开关。
    if (push.samples >= 2u) {
        let voxel = voxel_size(gi.volume.x, c0);
        let an = abs(ref_norm);
        var axis_u: vec3f;
        var axis_v: vec3f;
        var axis_w: vec3f;
        if (an.y >= an.x && an.y >= an.z) {
            axis_u = vec3f(1.0, 0.0, 0.0);
            axis_v = vec3f(0.0, 0.0, 1.0);
            axis_w = vec3f(0.0, 1.0, 0.0);
        } else if (an.x >= an.z) {
            axis_u = vec3f(0.0, 1.0, 0.0);
            axis_v = vec3f(0.0, 0.0, 1.0);
            axis_w = vec3f(1.0, 0.0, 0.0);
        } else {
            axis_u = vec3f(1.0, 0.0, 0.0);
            axis_v = vec3f(0.0, 1.0, 0.0);
            axis_w = vec3f(0.0, 0.0, 1.0);
        }
        let dom_n = dot(axis_w, ref_norm);
        let g = voxel_warp_position(ref_pos, ref_norm, voxel) / voxel - vec3f(0.5);
        let fu = fract(dot(g, axis_u));
        let fv = fract(dot(g, axis_v));

        var acc_l0 = vec3f(0.0);
        var acc_l1x = vec3f(0.0);
        var acc_l1y = vec3f(0.0);
        var acc_l1z = vec3f(0.0);
        var weight_sum = 0.0;

        for (var iv = 0u; iv < 2u; iv = iv + 1u) {
            let wv = select(1.0 - fv, fv, iv == 1u);
            let dv = (f32(iv) - fv) * voxel;
            for (var iu = 0u; iu < 2u; iu = iu + 1u) {
                let wu = select(1.0 - fu, fu, iu == 1u);
                let bw = wu * wv;
                if (bw <= 1e-5) {
                    continue;
                }
                let du = (f32(iu) - fu) * voxel;
                let off_grid = axis_u * du + axis_v * dv;
                let dw = -dot(off_grid, ref_norm) / select(1.0, dom_n, abs(dom_n) > 1e-4);
                let off_plane = off_grid + axis_w * dw;
                let corner = lookup_coplanar_corner(
                    ref_pos + off_plane,
                    ref_pos,
                    ref_norm,
                    voxel,
                    c0,
                    res,
                    cascades,
                );
                let w = bw * corner.weight;
                if (w > 1e-5) {
                    acc_l0 = acc_l0 + corner.l0 * w;
                    acc_l1x = acc_l1x + corner.l1x * w;
                    acc_l1y = acc_l1y + corner.l1y * w;
                    acc_l1z = acc_l1z + corner.l1z * w;
                    weight_sum = weight_sum + w;
                }
            }
        }

        if (weight_sum > 1e-4) {
            let inv_w = 1.0 / weight_sum;
            out_l0 = acc_l0 * inv_w;
            out_l1x_raw = acc_l1x * inv_w;
            out_l1y_raw = acc_l1y * inv_w;
            out_l1z_raw = acc_l1z * inv_w;
        }
    }

    let out_l1x = l1_encode_rgb(out_l1x_raw, out_l0);
    let out_l1y = l1_encode_rgb(out_l1y_raw, out_l0);
    let out_l1z = l1_encode_rgb(out_l1z_raw, out_l0);

    textureStore(scgi_l0_out, coord, vec4f(out_l0 * GI_PRE_EXPOSURE, coverage));
    textureStore(scgi_l1x_out, coord, vec4f(out_l1x, guide_phase));
    textureStore(scgi_l1y_out, coord, vec4f(out_l1y, 0.0));
    textureStore(scgi_l1z_out, coord, vec4f(out_l1z, 0.0));
}
