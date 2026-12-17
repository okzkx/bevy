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
        textureStore(scgi_l1x_out, coord, vec4f(0.5, 0.5, 0.5, guide_phase));
        textureStore(scgi_l1y_out, coord, vec4f(0.5, 0.5, 0.5, 0.0));
        textureStore(scgi_l1z_out, coord, vec4f(0.5, 0.5, 0.5, 0.0));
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
        textureStore(scgi_l1x_out, coord, vec4f(0.5, 0.5, 0.5, guide_phase));
        textureStore(scgi_l1y_out, coord, vec4f(0.5, 0.5, 0.5, 0.0));
        textureStore(scgi_l1z_out, coord, vec4f(0.5, 0.5, 0.5, 0.0));
        return;
    }

    let reference = lookup_world_cache(ref_pos, ref_norm, c0, res, cascades);
    let edge_fade = outer_volume_fade(gi.target_pos.xyz, ref_pos, gi.volume.x, res, cascades);
    let coverage = select(0.0, edge_fade, reference.usable);
    if (!reference.usable) {
        textureStore(scgi_l0_out, coord, vec4f(0.0));
        textureStore(scgi_l1x_out, coord, vec4f(0.5, 0.5, 0.5, guide_phase));
        textureStore(scgi_l1y_out, coord, vec4f(0.5, 0.5, 0.5, 0.0));
        textureStore(scgi_l1z_out, coord, vec4f(0.5, 0.5, 0.5, 0.0));
        return;
    }

    var acc_l0 = reference.l0;
    var acc_l1x = reference.l1x;
    var acc_l1y = reference.l1y;
    var acc_l1z = reference.l1z;
    var weight_sum = 1.0;

    // 切平面时空蓝噪声微抖动采样：柔化体素边界方格，同时严格留在当前表面切平面内防跨墙漏光。
    let extra_samples = clamp(push.samples, 1u, 8u) - 1u;
    if (extra_samples > 0u) {
        let basis = gi_tangent_basis(ref_norm);
        let voxel = voxel_size(gi.volume.x, c0);
        let jitter_radius = voxel * 0.45;
        let base_angle = dither * GI_TWO_PI;
        for (var i = 0u; i < extra_samples; i = i + 1u) {
            let fi = f32(i);
            let angle = base_angle + fi * GOLDEN_ANGLE;
            let r = sqrt((fi + 0.5) / f32(extra_samples)) * jitter_radius;
            let tap_pos = ref_pos + basis * vec3f(cos(angle) * r, sin(angle) * r, 0.0);
            let tc = resolve_cascade(gi.target_pos.xyz, tap_pos, gi.volume.x, res, cascades);
            if (tc == INVALID_PATCH) {
                continue;
            }
            let sample = lookup_world_cache(tap_pos, ref_norm, tc, res, cascades);
            if (!sample.usable) {
                continue;
            }
            let w = 0.5;
            acc_l0 = acc_l0 + sample.l0 * w;
            acc_l1x = acc_l1x + sample.l1x * w;
            acc_l1y = acc_l1y + sample.l1y * w;
            acc_l1z = acc_l1z + sample.l1z * w;
            weight_sum = weight_sum + w;
        }
    }

    let out_l0 = acc_l0 / weight_sum;
    let out_l1x = l1_encode_rgb(acc_l1x / weight_sum, out_l0);
    let out_l1y = l1_encode_rgb(acc_l1y / weight_sum, out_l0);
    let out_l1z = l1_encode_rgb(acc_l1z / weight_sum, out_l0);

    textureStore(scgi_l0_out, coord, vec4f(out_l0 * GI_PRE_EXPOSURE, coverage));
    textureStore(scgi_l1x_out, coord, vec4f(out_l1x, guide_phase));
    textureStore(scgi_l1y_out, coord, vec4f(out_l1y, 0.0));
    textureStore(scgi_l1z_out, coord, vec4f(out_l1z, 0.0));
}
