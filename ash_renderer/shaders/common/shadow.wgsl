// Shadow v2 硬件比较采样与物理 PCSS 公共片段：
// - 单张 5 层 texture_depth_2d_array（layer 0/1 为双缓冲 c0，layer 2/3/4 为持久缓存 c1..c3）
// - 硬件 sampler_comparison（CompareOp::GREATER_OR_EQUAL，2×2 硬件双线性 PCF）
// - 世界角半径物理 PCSS + 全亮/全遮挡双端早退 + RPDB 接收面斜率偏置 + IGN 蓝噪声旋转
// - IGN 抖动单采样级联过渡 / 双级平滑混合 + 末级远距平滑淡出（闭环 F30）
//
// 调用入口须声明全局：
//   shadow: ShadowUniforms
//   shadow_map_array: texture_depth_2d_array
//   shadow_cmp_sampler: sampler_comparison

const SHADOW_GOLDEN_ANGLE: f32 = 2.3999632;
const SHADOW_FADE_FRACTION: f32 = 0.12;
const SHADOW_FAR_FADE_FRACTION: f32 = 0.12;
const SHADOW_FLAG_PCSS: u32 = 1u;
const SHADOW_FLAG_SMOOTH_BLEND: u32 = 2u;
const SHADOW_FLAG_TRANSPARENT: u32 = 4u;

fn shadow_layer(ci: u32) -> i32 {
    let c0_layer = i32(shadow.map_size.z + 0.5);
    return select(i32(ci + 1u), c0_layer, ci == 0u);
}

// Interleaved Gradient Noise：高频蓝噪声分布、无世界坐标周期条纹，屏幕静态零沸腾。
fn shadow_ign(pixel: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2f(0.06711056, 0.00583715))));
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

// Receiver Plane Depth Bias：由屏幕世界导数推导光空间 ∂z/∂u、∂z/∂v，精准贴合接收面斜率。
fn shadow_rpdb(ci: u32, dwdx: vec3f, dwdy: vec3f, max_slope: f32) -> vec2f {
    let vp = shadow.cascade_view_proj[ci];
    let dldx = (vp * vec4f(dwdx, 0.0)).xyz;
    let dldy = (vp * vec4f(dwdy, 0.0)).xyz;
    let duv_dx = vec2f(dldx.x * 0.5, -dldx.y * 0.5);
    let duv_dy = vec2f(dldy.x * 0.5, -dldy.y * 0.5);
    let det = duv_dx.x * duv_dy.y - duv_dx.y * duv_dy.x;
    if (abs(det) < 1e-10) {
        return vec2f(0.0);
    }
    let inv_det = 1.0 / det;
    let dz_du = (duv_dy.y * dldx.z - duv_dx.y * dldy.z) * inv_det;
    let dz_dv = (-duv_dy.x * dldx.z + duv_dx.x * dldy.z) * inv_det;
    return clamp(vec2f(dz_du, dz_dv), vec2f(-max_slope), vec2f(max_slope));
}

// 单级联硬件 PCF / 物理 PCSS v2：硬件深度偏置已在光栅期生效，片元端仅用微小法线抬升 + RPDB。
fn shadow_eval_cascade(
    ci: u32,
    world_pos: vec3f,
    dwdx: vec3f,
    dwdy: vec3f,
    n: vec3f,
    no_l: f32,
    rot: f32,
) -> f32 {
    let map_size = max(shadow.map_size.x, 1.0);
    let inv_map = 1.0 / map_size;
    let texel_world = shadow.texel_world[ci];
    let inv_span = shadow.inv_span[ci];
    // 硬件 depthBias 已承担三角形斜率偏置，这里仅需 0.35~1.0 texel 轻法线抬升（告别 Peter-Panning）
    let normal_lift = texel_world * (0.35 + 0.65 * (1.0 - no_l));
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
    let tan_sun = max(shadow.pcss_params.x, 0.001);

    // 钳位 RPDB 斜率防轮廓边深度跳变爆炸
    let max_rpdb = 2.0 * texel_world * inv_span * map_size;
    let rpdb = shadow_rpdb(ci, dwdx, dwdy, max_rpdb);
    // 微小常数偏置（适配 D16_UNORM 量化精度）
    let base_bias = max(0.00018, 0.25 * texel_world * inv_span);
    let own_z = ndc.z + base_bias;

    let step_c = cos(SHADOW_GOLDEN_ANGLE);
    let step_s = sin(SHADOW_GOLDEN_ANGLE);
    let rot_c = cos(rot);
    let rot_s = sin(rot);

    var radius_texels = clamp((0.025 + 1.5 * tan_sun) / max(texel_world, 1e-4), 0.75, 2.5);
    if (use_pcss && blocker_taps > 0u) {
        // 世界尺度 blocker 搜索半径：消除近硬远糊的物理尺度倒挂
        let search_m = clamp(0.16 + 10.0 * tan_sun, 0.06, 0.55);
        let search_texels = clamp(search_m / max(texel_world, 1e-4), 1.0, 5.5);
        let max_px = i32(map_size) - 1;
        let center_px = uv * map_size;

        var blocker_sum = 0.0;
        var blocker_count = 0u;
        var rc = rot_c;
        var rs = rot_s;
        for (var i = 0u; i < blocker_taps; i = i + 1u) {
            let r = sqrt((f32(i) + 0.5) / f32(blocker_taps)) * search_texels;
            let off_px = vec2f(rc, rs) * r;
            let off_uv = off_px * inv_map;
            let sample_px = clamp(vec2<i32>(center_px + off_px), vec2<i32>(0), vec2<i32>(max_px));
            let d = textureLoad(shadow_map_array, sample_px, layer, 0);
            let ref_z = own_z + dot(rpdb, off_uv);
            if (d > ref_z) {
                blocker_sum = blocker_sum + d;
                blocker_count = blocker_count + 1u;
            }
            let nc = rc * step_c - rs * step_s;
            rs = rc * step_s + rs * step_c;
            rc = nc;
        }
        // 早退 ①：无遮挡体 → 全亮直出，跳过全部 PCF 循环
        if (blocker_count == 0u) {
            return 1.0;
        }
        let avg_blocker_z = blocker_sum / f32(blocker_count);
        let blocker_dist_m = max((avg_blocker_z - ndc.z) / max(inv_span, 1e-6), 0.0);
        let penumbra_m = blocker_dist_m * tan_sun * 2.0;
        radius_texels = clamp(penumbra_m / max(texel_world, 1e-4), 0.75, 7.0);
        // 早退 ②：搜索盘全遮挡且半影半径落于搜索盘内 → 实心影区直接返回 0.0，省去全部 PCF
        if (blocker_count == blocker_taps && radius_texels <= search_texels * 0.95) {
            return 0.0;
        }
    }

    // 硬件 2×2 双线性深度比较采样（每 tap = 4 texel 硬件比较）
    var lit = 0.0;
    var rc = rot_c;
    var rs = rot_s;
    for (var i = 0u; i < pcf_taps; i = i + 1u) {
        let r = sqrt((f32(i) + 0.5) / f32(pcf_taps)) * radius_texels;
        let off_uv = vec2f(rc, rs) * (r * inv_map);
        let ref_z = clamp(own_z + dot(rpdb, off_uv), 0.0, 1.0);
        lit = lit + textureSampleCompareLevel(
            shadow_map_array,
            shadow_cmp_sampler,
            uv + off_uv,
            layer,
            ref_z,
        );
        let nc = rc * step_c - rs * step_s;
        rs = rc * step_s + rs * step_c;
        rc = nc;
    }
    return lit / f32(pcf_taps);
}

// 全屏 ScreenShadow 入口调用：选级 + IGN 抖动/双级平滑过渡（闭环 F30）+ 远距平滑淡出。
fn shadow_eval_screen(
    world_pos: vec3f,
    dwdx: vec3f,
    dwdy: vec3f,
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

    let noise = shadow_ign(pixel);
    let rot = noise * 6.2831853;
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
        // Low/Medium 走 IGN 抖动单采样级联过渡：过渡带零翻倍采样且消灭硬切线
        if (!smooth_blend && blend_fade > 0.0) {
            let dither = shadow_ign(pixel + vec2f(17.0, 31.0));
            if (blend_fade > dither) {
                ci = ci + 1u;
            }
            blend_fade = 0.0;
        }
    }

    var used = 4u;
    var vis = 1.0;
    for (var c = ci; c < 4u; c = c + 1u) {
        let v = shadow_eval_cascade(c, world_pos, dwdx, dwdy, n, no_l, rot);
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
        let next_v = shadow_eval_cascade(used + 1u, world_pos, dwdx, dwdy, n, no_l, rot);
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
    let rot = shadow_ign(pixel) * 6.2831853;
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
