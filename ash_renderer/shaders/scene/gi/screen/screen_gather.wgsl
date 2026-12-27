// 1/4 屏幕查表（2D 8×8 workgroup）：
// - 直接消费 screen_guide 预计算的 FP32 世界位置与 9-tap 几何平法线，天空与体积外写 coverage = 0 退回 IBL，
//   体积内查表全未命中写 SCGI_INTERNAL_MISS_COV（-1.0）与体积外严格区分；
// - 中心查表仅作 0.01 保底权且中心 miss 不早退，按真实 push.samples（Low 2 / Med 4 / High 8 / Ultra 16）
//   执行切平面圆盘蓝噪声抖动 + 小锥角法线抖动（cos_spread = 0.92），消除体素马赛克、45° 斜面阶跃与曲面 16 桶折面带；
// - 强制过滤 rank == 0（可见面屏幕播种槽）与共面几何检验，防止薄墙背面 bounce 槽漏光；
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

const GATHER_CENTER_FLOOR_WEIGHT: f32 = 0.01;
const GATHER_NORMAL_CONE_COS: f32 = 0.92;
const GATHER_DISK_RADIUS_VOXELS: f32 = 0.65;

struct CacheLookup {
    usable: bool,
    sky_open: f32,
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

// 中心参考查表：从 c0 起向上查找首个已估计的 rank == 0 可见面 patch，阻断离屏 bounce 槽穿薄墙。
fn lookup_world_cache(p: vec3f, n: vec3f, c0: u32, res: u32, cascades: u32) -> CacheLookup {
    var out: CacheLookup;
    out.usable = false;
    out.sky_open = 0.0;
    out.l0 = vec3f(0.0);
    out.l1x = vec3f(0.0);
    out.l1y = vec3f(0.0);
    out.l1z = vec3f(0.0);

    var patch_slot = INVALID_PATCH;
    for (var c = c0; c < cascades; c = c + 1u) {
        let key = lookup_cell_key_at_cascade(p, n, c, gi.volume.x, res, gi.cascade_offsets);
        let candidate = cell_patch[key.cell];
        if (candidate != INVALID_PATCH) {
            let st = patch_statistics[candidate];
            if (st.update_count >= 1u && (st.state & 0xFFu) == 0u) {
                patch_slot = candidate;
                break;
            }
        }
    }
    if (patch_slot == INVALID_PATCH) {
        return out;
    }
    let irr = load_patch_irradiance(patch_slot);
    out.usable = true;
    out.sky_open = clamp(patch_statistics[patch_slot].variance.w, 0.0, 1.0);
    out.l0 = irr.l0.xyz;
    out.l1x = irr.l1x.xyz;
    out.l1y = irr.l1y.xyz;
    out.l1z = irr.l1z.xyz;
    return out;
}

struct JitterLookup {
    weight: f32,
    sky_open: f32,
    l0: vec3f,
    l1x: vec3f,
    l1y: vec3f,
    l1z: vec3f,
}

// 切平面 + 法线锥抖动查表：强制校验 rank == 0 可见面、法线点积 >= 0.72 与对称切平面距离 <= 0.40·voxel。
fn lookup_jittered_sample(
    tap_pos: vec3f,
    tap_norm: vec3f,
    ref_pos: vec3f,
    ref_norm: vec3f,
    voxel: f32,
    c0: u32,
    res: u32,
    cascades: u32,
) -> JitterLookup {
    var out: JitterLookup;
    out.weight = 0.0;
    out.sky_open = 0.0;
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
        let key = lookup_cell_key_at_cascade(tap_pos, tap_norm, c, gi.volume.x, res, gi.cascade_offsets);
        let candidate = cell_patch[key.cell];
        if (candidate != INVALID_PATCH) {
            let st = patch_statistics[candidate];
            if (st.update_count >= 1u && (st.state & 0xFFu) == 0u) {
                patch_slot = candidate;
                break;
            }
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
    if (n_dot < 0.72) {
        return out;
    }
    let delta = n_geo.position.xyz - ref_pos;
    let plane_dist = max(abs(dot(delta, ref_norm)), abs(dot(delta, n_norm)));
    if (plane_dist > voxel * 0.40) {
        return out;
    }

    let geom_w = (n_dot * n_dot) * exp(-plane_dist / max(voxel * 0.22, 1e-3));
    if (geom_w <= 1e-4) {
        return out;
    }

    let irr = load_patch_irradiance(patch_slot);
    out.weight = geom_w;
    out.sky_open = clamp(patch_statistics[patch_slot].variance.w, 0.0, 1.0);
    out.l0 = irr.l0.xyz;
    out.l1x = irr.l1x.xyz;
    out.l1y = irr.l1y.xyz;
    out.l1z = irr.l1z.xyz;
    return out;
}

fn store_empty(coord: vec2i) {
    textureStore(scgi_l0_out, coord, vec4f(0.0));
    textureStore(scgi_l1x_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
    textureStore(scgi_l1y_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
    textureStore(scgi_l1z_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
}

fn store_internal_miss(coord: vec2i) {
    textureStore(scgi_l0_out, coord, vec4f(0.0, 0.0, 0.0, SCGI_INTERNAL_MISS_COV));
    textureStore(scgi_l1x_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
    textureStore(scgi_l1y_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
    textureStore(scgi_l1z_out, coord, vec4f(L1_ZERO_CODE, L1_ZERO_CODE, L1_ZERO_CODE, 0.0));
}

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= push.low_w || gid.y >= push.low_h) {
        return;
    }
    let coord = vec2i(gid.xy);
    let g_pos = textureLoad(guide_pos_in, coord);
    let g_norm = textureLoad(guide_norm_in, coord);
    if (!(g_pos.w > 0.0)) {
        store_empty(coord);
        return;
    }

    let ref_pos = g_pos.xyz;
    let ref_norm = g_norm.xyz;
    let res = u32(gi.volume.y);
    let cascades = u32(gi.volume.z);
    let dither = gi_ign(vec2f(gid.xy), push.frame_index);
    let c0 = resolve_cascade_dithered(gi.target_pos.xyz, ref_pos, gi.volume.x, res, cascades, dither);
    if (c0 == INVALID_PATCH) {
        store_empty(coord);
        return;
    }

    let edge_fade = outer_volume_fade(gi.target_pos.xyz, ref_pos, gi.volume.x, res, cascades);
    if (edge_fade <= 0.0) {
        store_empty(coord);
        return;
    }
    let reference = lookup_world_cache(ref_pos, ref_norm, c0, res, cascades);

    // samples == 1 保留单点确定性参考查表 A/B 开关。
    if (push.samples <= 1u) {
        if (!reference.usable) {
            store_internal_miss(coord);
            return;
        }
        let out_l1x = l1_encode_rgb(reference.l1x, reference.l0);
        let out_l1y = l1_encode_rgb(reference.l1y, reference.l0);
        let out_l1z = l1_encode_rgb(reference.l1z, reference.l0);
        textureStore(scgi_l0_out, coord, vec4f(reference.l0 * GI_PRE_EXPOSURE, edge_fade));
        textureStore(scgi_l1x_out, coord, vec4f(out_l1x, reference.sky_open));
        textureStore(scgi_l1y_out, coord, vec4f(out_l1y, 0.0));
        textureStore(scgi_l1z_out, coord, vec4f(out_l1z, 0.0));
        return;
    }

    // 中心样本仅作 0.01 保底权，且中心 miss 不早退，交由切平面抖动邻域救回以杜绝室内空洞漏天光。
    var acc_l0 = vec3f(0.0);
    var acc_l1x = vec3f(0.0);
    var acc_l1y = vec3f(0.0);
    var acc_l1z = vec3f(0.0);
    var acc_sky_open = 0.0;
    var weight_sum = 0.0;
    if (reference.usable) {
        acc_l0 = reference.l0 * GATHER_CENTER_FLOOR_WEIGHT;
        acc_l1x = reference.l1x * GATHER_CENTER_FLOOR_WEIGHT;
        acc_l1y = reference.l1y * GATHER_CENTER_FLOOR_WEIGHT;
        acc_l1z = reference.l1z * GATHER_CENTER_FLOOR_WEIGHT;
        acc_sky_open = reference.sky_open * GATHER_CENTER_FLOOR_WEIGHT;
        weight_sum = GATHER_CENTER_FLOOR_WEIGHT;
    }

    let voxel = voxel_size(gi.volume.x, c0);
    let basis = gi_tangent_basis(ref_norm);
    let n_samples = clamp(push.samples, 2u, 16u);
    let inv_n = 1.0 / f32(n_samples);
    let f_off0 = vec2i(i32((push.frame_index * 17u) & 63u), i32((push.frame_index * 31u) & 63u));
    let f_off1 = vec2i(i32((push.frame_index * 23u) & 63u), i32((push.frame_index * 13u) & 63u));
    let bn0 = blue_noise_8x8(coord, f_off0);
    let bn1 = blue_noise_8x8(coord + vec2i(3, 5), f_off1);

    for (var i = 0u; i < n_samples; i = i + 1u) {
        let fi = f32(i);
        // 切平面分层蓝噪声圆盘偏移：跨越体素接缝而不糊穿窄柱线脚。
        let angle = (fi + bn0) * inv_n * TWO_PI + bn1 * TWO_PI;
        let radius = sqrt(fract(fi * 0.61803399 + bn1)) * (voxel * GATHER_DISK_RADIUS_VOXELS);
        let tap_pos = ref_pos + (basis[0] * cos(angle) + basis[1] * sin(angle)) * radius;

        // 小锥角法线抖动（cos_spread = 0.92）：平滑跨越八面体 16 方向桶边界，消除圆柱/拱门折面色带。
        let u_cos = fract(fi * 0.75487766 + bn0);
        let u_phi = fract(fi * 0.56984029 + bn1);
        let cos_t = mix(GATHER_NORMAL_CONE_COS, 1.0, u_cos);
        let sin_t = sqrt(max(1.0 - cos_t * cos_t, 0.0));
        let phi_n = TWO_PI * u_phi;
        let tap_norm = normalize(basis * vec3f(sin_t * cos(phi_n), sin_t * sin(phi_n), cos_t));

        let hit = lookup_jittered_sample(
            tap_pos,
            tap_norm,
            ref_pos,
            ref_norm,
            voxel,
            c0,
            res,
            cascades,
        );
        if (hit.weight > 0.0) {
            acc_l0 = acc_l0 + hit.l0 * hit.weight;
            acc_l1x = acc_l1x + hit.l1x * hit.weight;
            acc_l1y = acc_l1y + hit.l1y * hit.weight;
            acc_l1z = acc_l1z + hit.l1z * hit.weight;
            acc_sky_open = acc_sky_open + hit.sky_open * hit.weight;
            weight_sum = weight_sum + hit.weight;
        }
    }

    if (weight_sum <= 1e-6) {
        store_internal_miss(coord);
        return;
    }

    let inv_w = 1.0 / weight_sum;
    let out_l0 = acc_l0 * inv_w;
    let out_l1x = l1_encode_rgb(acc_l1x * inv_w, out_l0);
    let out_l1y = l1_encode_rgb(acc_l1y * inv_w, out_l0);
    let out_l1z = l1_encode_rgb(acc_l1z * inv_w, out_l0);
    let out_sky_open = clamp(acc_sky_open * inv_w, 0.0, 1.0);

    textureStore(scgi_l0_out, coord, vec4f(out_l0 * GI_PRE_EXPOSURE, edge_fade));
    textureStore(scgi_l1x_out, coord, vec4f(out_l1x, out_sky_open));
    textureStore(scgi_l1y_out, coord, vec4f(out_l1y, 0.0));
    textureStore(scgi_l1z_out, coord, vec4f(out_l1z, 0.0));
}
