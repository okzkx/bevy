// 阴影硬件比较采样与物理 PCSS 公共片段：
// - 单张 5 层 texture_depth_2d_array（layer 0/1 为双缓冲 c0，layer 2/3/4 为持久缓存 c1..c3）
// - 硬件 sampler_comparison（CompareOp::GREATER_OR_EQUAL，2×2 硬件双线性 PCF）
// - 世界角半径物理 PCSS + 全亮/全遮挡双端早退 + RPDB 接收面斜率偏置 + IGN 蓝噪声旋转
// - IGN 抖动单采样级联过渡 / 双级平滑混合 + 末级远距平滑淡出
//
// 调用入口须声明全局：
//   shadow: ShadowUniforms
//   shadow_map_array: texture_depth_2d_array
//   shadow_cmp_sampler: sampler_comparison
// #import core/math

const SHADOW_GOLDEN_ANGLE: f32 = GOLDEN_ANGLE;
// 预计算黄金角旋转矩阵分量（cos/sin(GOLDEN_ANGLE)），省去每像素每级联的三角函数开销。
const SHADOW_STEP_C: f32 = -0.73736888;
const SHADOW_STEP_S: f32 = 0.67549029;
const SHADOW_FADE_FRACTION: f32 = 0.22;
const SHADOW_FAR_FADE_FRACTION: f32 = 0.12;
const SHADOW_FLAG_PCSS: u32 = 1u;
const SHADOW_FLAG_SMOOTH_BLEND: u32 = 2u;
const SHADOW_FLAG_TRANSPARENT: u32 = 4u;

fn shadow_layer(ci: u32) -> i32 {
    let c0_layer = i32(shadow.map_size.z + 0.5);
    return select(i32(ci + 1u), c0_layer, ci == 0u);
}

fn shadow_ign(pixel: vec2f) -> f32 {
    return ign_noise(pixel);
}

struct ShadowCascadePick {
    start: u32,
    view_depth: f32,
}

fn shadow_pick_cascade(world_pos: vec3f) -> ShadowCascadePick {
    let view_depth = dot(world_pos - shadow.camera_pos.xyz, shadow.camera_forward.xyz);
    var start = 4u;
    for (var c = 0u; c < 4u; c = c + 1u) {
        if (view_depth <= shadow.splits[c]) {
            start = c;
            break;
        }
    }
    var pick: ShadowCascadePick;
    pick.start = start;
    pick.view_depth = view_depth;
    return pick;
}

// 末级最远 12% 距离平滑淡出至 1.0，消灭移动中的阴影消失悬崖。
fn shadow_far_fade(view_depth: f32) -> f32 {
    let far = max(shadow.map_size.w, shadow.splits[3]);
    let start = far * (1.0 - SHADOW_FAR_FADE_FRACTION);
    return smoothstep(start, far, view_depth);
}

// Analytic Receiver Plane Depth Bias：由接收面法线直接解析光空间 ∂z/∂u、∂z/∂v，
// 避免屏幕空间 dpdx/dpdy 在薄壳边角与倒角处跨深度断层爆炸导致的接缝漏光。
fn shadow_rpdb_analytic(ci: u32, n: vec3f, no_l: f32, texel_world: f32, inv_span: f32, map_size: f32) -> vec2f {
    let vp = shadow.cascade_view_proj[ci];
    let axis_x = normalize(vec3f(vp[0].x, vp[1].x, vp[2].x));
    let axis_y = normalize(vec3f(vp[0].y, vp[1].y, vp[2].y));
    let nx = dot(n, axis_x);
    let ny = dot(n, axis_y);
    let nz = max(no_l, 0.22);
    let slope_texel = clamp(vec2f(-nx / nz, ny / nz), vec2f(-2.5), vec2f(2.5));
    return slope_texel * (texel_world * inv_span * map_size);
}

// 单级联硬件 PCF / 物理 PCSS v2：配合 D32_SFLOAT 与深度重建几何平面法线，
// 仅需轻量法线抬升（抑制薄壳穿缝白线与 Peter-Panning）+ Blocker/PCF 双向解析 RPDB。
fn shadow_eval_cascade(
    ci: u32,
    world_pos: vec3f,
    n: vec3f,
    no_l: f32,
    rot_blocker: f32,
    rot_pcf: f32,
) -> f32 {
    let map_size = max(shadow.map_size.x, 1.0);
    let inv_map = 1.0 / map_size;
    let texel_world = shadow.texel_world[ci];
    let inv_span = shadow.inv_span[ci];
    // D32_SFLOAT + 几何平面法线 + 双向 RPDB 下收紧法线抬升，清零 Zero Day 薄壳接缝白线并收紧挑檐脱脚
    let normal_lift = texel_world * (0.10 + 0.25 * (1.0 - no_l));
    let lifted = world_pos + n * normal_lift;
    let cs = shadow.cascade_view_proj[ci] * vec4f(lifted, 1.0);
    let ndc = cs.xyz / cs.w;
    let uv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - 0.5 * ndc.y);
    let margin_uv = 8.0 * inv_map;
    if (any(uv < vec2f(margin_uv)) || any(uv > vec2f(1.0 - margin_uv)) || ndc.z < 0.0 || ndc.z > 1.0) {
        return -1.0;
    }

    let layer = shadow_layer(ci);
    let flags = u32(shadow.pcss_params.w + 0.5);
    let use_pcss = (flags & SHADOW_FLAG_PCSS) != 0u;
    let blocker_taps = min(u32(shadow.pcss_params.y + 0.5), 16u);
    let pcf_taps = clamp(u32(shadow.pcss_params.z + 0.5), 4u, 16u);
    let tan_sun = max(shadow.pcss_params.x, 0.0);
    let hard_mode = tan_sun <= 0.001;

    // 微小常数偏置（适配 D32_SFLOAT 24-bit 尾数精度）
    let base_bias = max(0.00002, 0.08 * texel_world * inv_span);
    let own_z = ndc.z + base_bias;

    let blk_c = cos(rot_blocker);
    let blk_s = sin(rot_blocker);
    let pcf_c = cos(rot_pcf);
    let pcf_s = sin(rot_pcf);
    let inv_texel = 1.0 / max(texel_world, 1e-4);

    // 提前计算解析接收面斜率梯度（RPDB），同时服务 Blocker 搜索与 PCF 滤波，消除平地自遮蔽条纹。
    let rpdb = shadow_rpdb_analytic(ci, n, no_l, texel_world, inv_span, map_size);

    // 世界尺度锚定默认滤波与 PCSS 半影上下界，消除跨 c0→c1 级联时半影软硬度瞬间跳变。
    let min_penumbra_m = 0.008;
    let max_penumbra_m = 0.35;
    var radius_texels = select(
        clamp(clamp(0.015 + 1.5 * tan_sun, min_penumbra_m, max_penumbra_m) * inv_texel, 0.35, 2.5),
        0.35,
        hard_mode,
    );
    if (!hard_mode && use_pcss && blocker_taps > 0u) {
        // 世界尺度 blocker 搜索半径：消除近硬远糊的物理尺度倒挂
        let search_m = clamp(0.16 + 10.0 * tan_sun, 0.06, 0.55);
        let search_texels = clamp(search_m * inv_texel, 1.0, 5.5);
        let blocker_rpdb_max = max(search_texels * 1.25, 1.5) * texel_world * inv_span;
        let max_px = i32(map_size) - 1;
        let center_px = uv * map_size;
        let inv_blocker_taps = 1.0 / f32(blocker_taps);

        var blocker_sum = 0.0;
        var blocker_count = 0u;
        var rc = blk_c;
        var rs = blk_s;
        for (var i = 0u; i < blocker_taps; i = i + 1u) {
            let r = sqrt((f32(i) + 0.5) * inv_blocker_taps) * search_texels;
            let off_px = vec2f(rc, rs) * r;
            let off_uv = off_px * inv_map;
            let sample_px = clamp(vec2<i32>(center_px + off_px), vec2<i32>(0), vec2<i32>(max_px));
            let d = textureLoad(shadow_map_array, sample_px, layer, 0);
            let rpdb_delta = clamp(dot(rpdb, off_uv), -blocker_rpdb_max, blocker_rpdb_max);
            let ref_z = clamp(own_z + rpdb_delta, 0.0, 1.0);
            if (d > ref_z) {
                blocker_sum = blocker_sum + (d - rpdb_delta);
                blocker_count = blocker_count + 1u;
            }
            let nc = rc * SHADOW_STEP_C - rs * SHADOW_STEP_S;
            rs = rc * SHADOW_STEP_S + rs * SHADOW_STEP_C;
            rc = nc;
        }
        // 早退 ①：无遮挡体 → 全亮直出，跳过全部 PCF 循环
        if (blocker_count == 0u) {
            return 1.0;
        }
        let avg_blocker_z = blocker_sum / f32(blocker_count);
        let blocker_dist_m = max((avg_blocker_z - ndc.z) / max(inv_span, 1e-6), 0.0);
        let penumbra_m = blocker_dist_m * tan_sun * 2.0;
        let world_r_texels = clamp(penumbra_m, min_penumbra_m, max_penumbra_m) * inv_texel;
        radius_texels = clamp(world_r_texels, 0.35, 8.0);
        // 早退 ②：搜索盘全遮挡且半影半径落于搜索盘内 → 实心影区直接返回 0.0，省去全部 PCF
        if (blocker_count == blocker_taps && radius_texels <= search_texels * 0.95) {
            return 0.0;
        }
    }

    // 滤波端 RPDB 上限与实际半影半径联动，消除宽半影迎光侧自遮蔽暗带与平地条纹
    let max_rpdb_z = max(radius_texels * 1.25, 1.5) * texel_world * inv_span;
    let inv_pcf_taps = 1.0 / f32(pcf_taps);
    let radius_uv = radius_texels * inv_map;

    // 硬件 2×2 双线性深度比较采样（独立去相关蓝噪声旋转角，每 tap = 4 texel 硬件比较）
    var lit = 0.0;
    var rc = pcf_c;
    var rs = pcf_s;
    for (var i = 0u; i < pcf_taps; i = i + 1u) {
        let r_uv = sqrt((f32(i) + 0.5) * inv_pcf_taps) * radius_uv;
        let off_uv = vec2f(rc, rs) * r_uv;
        let rpdb_off = clamp(dot(rpdb, off_uv), -max_rpdb_z, max_rpdb_z);
        let ref_z = clamp(own_z + rpdb_off, 0.0, 1.0);
        lit = lit + textureSampleCompareLevel(
            shadow_map_array,
            shadow_cmp_sampler,
            uv + off_uv,
            layer,
            ref_z,
        );
        let nc = rc * SHADOW_STEP_C - rs * SHADOW_STEP_S;
        rs = rc * SHADOW_STEP_S + rs * SHADOW_STEP_C;
        rc = nc;
    }
    return lit * inv_pcf_taps;
}

// 全屏 ScreenShadow 入口调用：选级 + IGN 抖动/双级平滑过渡（闭环 F30）+ 远距平滑淡出。
fn shadow_eval_screen(
    world_pos: vec3f,
    n: vec3f,
    no_l: f32,
    pixel: vec2f,
) -> f32 {
    if (shadow.map_size.y < 0.5) {
        return 1.0;
    }
    let pick = shadow_pick_cascade(world_pos);
    if (pick.start >= 4u) {
        return 1.0;
    }
    let far_fade = shadow_far_fade(pick.view_depth);
    if (far_fade >= 1.0) {
        return 1.0;
    }

    let pixel_i = vec2<i32>(i32(pixel.x), i32(pixel.y));
    let rot_blocker = blue_noise_8x8(pixel_i, vec2<i32>(0, 0)) * TWO_PI;
    let rot_pcf = blue_noise_8x8(pixel_i, vec2<i32>(3, 5)) * TWO_PI;
    let flags = u32(shadow.pcss_params.w + 0.5);
    let smooth_blend = (flags & SHADOW_FLAG_SMOOTH_BLEND) != 0u;

    // 级联过渡带判定
    var ci = pick.start;
    var blend_fade = 0.0;
    if (ci + 1u < 4u) {
        let prev = max(ci, 1u) - 1u;
        let near_d = select(shadow.screen_params.z, shadow.splits[prev], ci > 0u);
        let far_d = shadow.splits[ci];
        let band = max((far_d - near_d) * SHADOW_FADE_FRACTION, 1e-3);
        blend_fade = smoothstep(far_d - band, far_d, pick.view_depth);
        // Low 档走去相关蓝噪声抖动单采样级联过渡；Medium 及以上走双级平滑线性混合
        if (!smooth_blend && blend_fade > 0.0) {
            let dither = blue_noise_8x8(pixel_i, vec2<i32>(2, 6));
            if (blend_fade > dither) {
                ci = ci + 1u;
            }
            blend_fade = 0.0;
        }
    }

    var used = 4u;
    var vis = 1.0;
    for (var c = ci; c < 4u; c = c + 1u) {
        let v = shadow_eval_cascade(c, world_pos, n, no_l, rot_blocker, rot_pcf);
        if (v >= 0.0) {
            vis = v;
            used = c;
            break;
        }
    }
    if (used >= 4u) {
        return 1.0;
    }
    if (smooth_blend && blend_fade > 0.0 && used == pick.start && used + 1u < 4u) {
        let next_v = shadow_eval_cascade(used + 1u, world_pos, n, no_l, rot_blocker, rot_pcf);
        if (next_v >= 0.0) {
            vis = mix(vis, next_v, blend_fade);
        }
    }
    return mix(vis, 1.0, far_fade);
}

// 透明层轻量 4-tap 硬件 PCF（供 transparent_forward.wgsl 接影，遵循同一开关与远距淡出）。
fn shadow_visibility_fast(world_pos: vec3f, n: vec3f, light_dir: vec3f, pixel: vec2f) -> f32 {
    if (shadow.map_size.y < 0.5) {
        return 1.0;
    }
    let flags = u32(shadow.pcss_params.w + 0.5);
    if ((flags & SHADOW_FLAG_TRANSPARENT) == 0u) {
        return 1.0;
    }
    let pick = shadow_pick_cascade(world_pos);
    if (pick.start >= 4u) {
        return 1.0;
    }
    let far_fade = shadow_far_fade(pick.view_depth);
    if (far_fade >= 1.0) {
        return 1.0;
    }
    let no_l = clamp(dot(n, normalize(light_dir)), 0.0, 1.0);
    let map_size = max(shadow.map_size.x, 1.0);
    let inv_map = 1.0 / map_size;
    let pixel_i = vec2<i32>(i32(pixel.x), i32(pixel.y));
    let rot = blue_noise_8x8(pixel_i, vec2<i32>(1, 3)) * TWO_PI;
    let rc = cos(rot);
    let rs = sin(rot);
    let offs = array<vec2f, 4>(
        vec2f(rc, rs),
        vec2f(-rs, rc),
        vec2f(-rc, -rs),
        vec2f(rs, -rc),
    );
    for (var c = pick.start; c < 4u; c = c + 1u) {
        let texel_world = shadow.texel_world[c];
        let inv_span = shadow.inv_span[c];
        let lifted = world_pos + n * (texel_world * (0.5 + 0.8 * (1.0 - no_l)));
        let cs = shadow.cascade_view_proj[c] * vec4f(lifted, 1.0);
        let ndc = cs.xyz / cs.w;
        let uv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - 0.5 * ndc.y);
        let margin_uv = 3.0 * inv_map;
        if (all(uv >= vec2f(margin_uv)) && all(uv <= vec2f(1.0 - margin_uv)) && ndc.z >= 0.0 && ndc.z <= 1.0) {
            let layer = shadow_layer(c);
            let ref_z = clamp(ndc.z + max(0.0002, 0.35 * texel_world * inv_span), 0.0, 1.0);
            var lit = 0.0;
            for (var i = 0u; i < 4u; i = i + 1u) {
                lit = lit + textureSampleCompareLevel(
                    shadow_map_array,
                    shadow_cmp_sampler,
                    uv + offs[i] * (1.25 * inv_map),
                    layer,
                    ref_z,
                );
            }
            return mix(lit * 0.25, 1.0, far_fade);
        }
    }
    return 1.0;
}
