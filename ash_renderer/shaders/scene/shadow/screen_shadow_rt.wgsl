// 可选光线追踪太阳阴影 Pass（复用硬件 TLAS + MASK alpha test）：
// 直接输出至与 CSM v2 相同的全分辨率 R8_UNORM ShadowMask，下游合成与透明层零改动；
// 既可作为 Ultra 零偏移硬/软影选项，也作为 CSM 调优的地面真值（ground truth）视觉参照。
enable wgpu_ray_query;
enable wgpu_binding_array;
// #import core/fullscreen
// #import core/frame
// #import lighting/shadow_ubo
// #import core/instance
// #import ray_tracing/raytracing
// #import ray_tracing/raytracing_alpha

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(3) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(3) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(4) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(4) @binding(1) var samplers: binding_array<sampler>;
@group(5) @binding(0) var scene_tlas: acceleration_structure;
@group(5) @binding(1) var<storage, read> vertices: array<f32>;
@group(5) @binding(2) var<storage, read> indices: array<u32>;

const RT_SHADOW_TMAX: f32 = 1.0e4;
const RT_SHADOW_MASK: u32 = 0xFFu;

fn world_from_depth(uv: vec2f, depth: f32) -> vec3f {
    let ndc = vec3f(uv.x * 2.0 - 1.0, 1.0 - 2.0 * uv.y, depth);
    let world = frame.inv_view_proj * vec4f(ndc, 1.0);
    return world.xyz / world.w;
}

fn rt_ign(pixel: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2f(0.06711056, 0.00583715))));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let pixel_i = vec2<i32>(i32(in.clip.x), i32(in.clip.y));
    let depth = textureLoad(depth_tex, pixel_i, 0).r;
    if (depth <= 0.0) {
        return vec4f(1.0, 0.0, 0.0, 1.0);
    }
    let n_raw = textureLoad(normal_tex, pixel_i, 0).xyz;
    let n_len = length(n_raw);
    let n = select(vec3f(0.0, 1.0, 0.0), n_raw / max(n_len, 1e-6), n_len > 1e-5);
    let l = normalize(select(vec3f(0.0, 1.0, 0.0), frame.dir_to_light.xyz, length(frame.dir_to_light.xyz) > 1e-5));
    if (dot(n, l) <= 0.0) {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }

    let world_pos = world_from_depth(in.uv, depth);
    let dist_cam = length(world_pos - frame.camera_pos.xyz);
    // 自适应微小法线抬升，避免微米级自相交，同时保持零 Peter-Panning 真值
    let origin = world_pos + n * max(0.003, dist_cam * 0.0005);

    let tan_sun = max(shadow.pcss_params.x, 0.0);
    let pcf_taps = u32(shadow.pcss_params.z + 0.5);
    let spp = select(1u, 2u, pcf_taps >= 12u && tan_sun > 0.002);

    let up_ref = select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(l.y) > 0.99);
    let tangent = normalize(cross(up_ref, l));
    let bitangent = cross(l, tangent);

    var lit = 0.0;
    let base_angle = rt_ign(in.clip.xy) * 6.2831853;
    for (var s = 0u; s < spp; s = s + 1u) {
        var dir = l;
        if (tan_sun > 0.001) {
            let u1 = rt_ign(in.clip.xy + vec2f(f32(s) * 19.0 + 3.0, f32(s) * 37.0 + 7.0));
            let r = sqrt(u1) * tan_sun;
            let ang = base_angle + f32(s) * 2.3999632;
            dir = normalize(l + (tangent * cos(ang) + bitangent * sin(ang)) * r);
        }
        let occluded = trace_occluded_masked(origin, dir, 0.005, RT_SHADOW_TMAX, RT_SHADOW_MASK);
        lit = lit + select(1.0, 0.0, occluded);
    }
    return vec4f(lit / f32(spp), 0.0, 0.0, 1.0);
}
