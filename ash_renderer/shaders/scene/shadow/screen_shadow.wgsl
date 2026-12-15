// 独立全分辨率屏幕阴影遮罩 Pass（ScreenShadow）：
// 排在 ④ G-buffer 转只读之后、⑤ gbuffer_composite 之前，输出 R8_UNORM 阴影可见度。
// 特性：
// - 天空背景（depth == 0）与背光面（NoL <= 0）零采样早退
// - 硬件 sampler_comparison + 世界角半径物理 PCSS v2 + RPDB + IGN 级间过渡 + 远距淡出
// - 屏幕空间短步进接触阴影（Screen-Space Contact Shadows），消灭路沿/墙脚/杆底漂浮感
// #import fullscreen
// #import frame
// #import shadow_ubo
// #import shadow

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(2) @binding(1) var shadow_map_array: texture_depth_2d_array;
@group(2) @binding(2) var shadow_cmp_sampler: sampler_comparison;

fn world_from_depth(uv: vec2f, depth: f32) -> vec3f {
    let ndc = vec3f(uv.x * 2.0 - 1.0, 1.0 - 2.0 * uv.y, depth);
    let world = frame.inv_view_proj * vec4f(ndc, 1.0);
    return world.xyz / world.w;
}

// 屏幕空间短步进接触阴影：对中近距受光像素沿太阳方向在 G-buffer 深度上做短距离步进。
fn screen_space_contact_shadow(
    world_pos: vec3f,
    n: vec3f,
    l: vec3f,
    view_depth: f32,
    pixel: vec2f,
) -> f32 {
    if (shadow.contact_params.x < 0.5 || view_depth > 28.0) {
        return 1.0;
    }
    let steps = clamp(u32(shadow.contact_params.y + 0.5), 4u, 20u);
    let base_len = shadow.contact_params.z;
    let thickness = max(shadow.contact_params.w, 0.01);
    let near = max(shadow.screen_params.z, 0.01);
    // 随视距温和放大步进总长，保证中距依然能跨过屏幕像素，同时上限严控防薄片背后黑边
    let ray_len = min(base_len * (1.0 + view_depth * 0.035), 0.55);
    let start_pos = world_pos + n * (0.006 + view_depth * 0.0005);
    let jitter = shadow_ign(pixel + vec2f(5.0, 11.0));

    var hit = 0.0;
    for (var i = 0u; i < steps; i = i + 1u) {
        let t = (f32(i) + 0.35 + jitter * 0.65) / f32(steps);
        let p = start_pos + l * (ray_len * t);
        let clip = frame.view_proj * vec4f(p, 1.0);
        if (clip.w <= near) {
            break;
        }
        let ndc = clip.xyz / clip.w;
        let uv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - 0.5 * ndc.y);
        if (any(uv <= vec2f(0.002)) || any(uv >= vec2f(0.998))) {
            break;
        }
        let screen_dims = vec2<i32>(vec2u(textureDimensions(depth_tex)));
        let sample_px = clamp(
            vec2<i32>(uv * vec2f(screen_dims)),
            vec2<i32>(0),
            screen_dims - vec2<i32>(1),
        );
        let scene_z = textureLoad(depth_tex, sample_px, 0).r;
        if (scene_z <= 0.0) {
            continue;
        }
        let ray_linear = near / max(ndc.z, 1e-6);
        let scene_linear = near / max(scene_z, 1e-6);
        let dz = ray_linear - scene_linear;
        // 仅当光线刚好穿过前方紧邻几何（0.004 m < dz < thickness）时判接触遮挡
        let min_dz = 0.004 + view_depth * 0.0008;
        if (dz > min_dz && dz < thickness * (1.0 + view_depth * 0.04)) {
            // 屏幕边缘平滑衰减，杜绝边框黑边伪影
            let edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
            let edge_fade = smoothstep(0.0, 0.05, edge);
            let step_fade = 1.0 - smoothstep(0.75, 1.0, t);
            hit = max(hit, edge_fade * step_fade);
            if (hit >= 0.95) {
                break;
            }
        }
    }
    let dist_fade = 1.0 - smoothstep(20.0, 28.0, view_depth);
    return 1.0 - hit * dist_fade * 0.92;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let pixel_i = vec2<i32>(i32(in.clip.x), i32(in.clip.y));
    let depth = textureLoad(depth_tex, pixel_i, 0).r;
    // 在一致控制流内先算世界坐标与屏幕导数，满足 WGSL 对 dpdx/dpdy 的一致性要求
    let safe_depth = select(depth, 1.0, depth <= 0.0);
    let world_pos = world_from_depth(in.uv, safe_depth);
    let dwdx = dpdx(world_pos);
    let dwdy = dpdy(world_pos);

    if (depth <= 0.0) {
        return vec4f(1.0, 0.0, 0.0, 1.0);
    }
    let n_raw = textureLoad(normal_tex, pixel_i, 0).xyz;
    let n_len = length(n_raw);
    let n = select(vec3f(0.0, 1.0, 0.0), n_raw / max(n_len, 1e-6), n_len > 1e-5);
    let l = normalize(select(vec3f(0.0, 1.0, 0.0), frame.dir_to_light.xyz, length(frame.dir_to_light.xyz) > 1e-5));
    let no_l = dot(n, l);
    if (no_l <= 0.0) {
        // 背光面零阴影采样早退
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }

    let csm_vis = shadow_eval_screen(world_pos, dwdx, dwdy, n, no_l, in.clip.xy);
    var vis = csm_vis;
    if (csm_vis > 0.02) {
        let view_depth = dot(world_pos - shadow.camera_pos.xyz, shadow.camera_forward.xyz);
        let contact = screen_space_contact_shadow(world_pos, n, l, view_depth, in.clip.xy);
        vis = min(csm_vis, contact);
    }
    return vec4f(clamp(vis, 0.0, 1.0), 0.0, 0.0, 1.0);
}
