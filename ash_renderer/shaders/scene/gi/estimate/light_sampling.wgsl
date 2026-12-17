// 光源侧采样清单（compute）：按灯类型执行重要采样——点光均匀球面（Ω = 4π），
// 聚光按外锥角立体角均匀采锥（Ω = 2π(1 - cos θ_outer)），支持 MASK 透明裁切。
//
// 1/pdf = Ω · light_count 写入 `hit_normal.w`，供 estimation 重连接取样。
enable wgpu_ray_query;
enable wgpu_binding_array;
// #import gi/cell
// #import gi/sampling
// #import lighting/cluster
// #import gi/light_sample
// #import core/instance
// #import ray_tracing/raytracing
// #import ray_tracing/raytracing_alpha

@group(0) @binding(9) var<uniform> gi: GiUniforms;
@group(0) @binding(10) var<storage, read> gi_lights: array<LightRecord>;
@group(0) @binding(11) var<storage, read_write> light_samples: array<LightSample>;
@group(1) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(1) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(2) @binding(0) var scene_tlas: acceleration_structure;
@group(2) @binding(1) var<storage, read> vertices: array<f32>;
@group(2) @binding(2) var<storage, read> indices: array<u32>;
@group(3) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(3) @binding(1) var samplers: binding_array<sampler>;

var<immediate> push: PushLightSampling;
struct PushLightSampling {
    sample_count: u32,
    light_count: u32,
}

const RAY_MASK: u32 = 0xFFu;
const LIGHT_RAY_TMIN: f32 = 0.01;

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let idx = gid.x;
    if (idx >= push.sample_count) {
        return;
    }
    var record: LightSample;
    record.hit_pos = vec4f(0.0);
    record.hit_normal = vec4f(0.0);
    record.albedo = vec4f(0.0);
    record.info = vec4u(0u, 0u, 0u, 0u);

    let light_count = push.light_count;
    if (light_count == 0u) {
        light_samples[idx] = record;
        return;
    }
    let light_index = idx % light_count;
    let light = gi_lights[light_index];
    if (light.pos_radius.w <= 0.0) {
        light_samples[idx] = record;
        return;
    }

    var rng = gi_r2_init(low_bias_hash_32(idx), gi.frame.x);
    let u = gi_r2_sample2(rng, 0u);
    var direction: vec3f;
    var solid_angle: f32;
    if (light_record_type(light) == LIGHT_TYPE_SPOT) {
        let dir_len = length(light.dir.xyz);
        if (dir_len <= 1e-6) {
            light_samples[idx] = record;
            return;
        }
        let spot_dir = light.dir.xyz / dir_len;
        let cos_outer = clamp(light.cos_outer, -1.0, 0.9999);
        let cos_theta = mix(cos_outer, 1.0, u.x);
        let sin_theta = sqrt(max(0.0, 1.0 - cos_theta * cos_theta));
        let phi = GI_TWO_PI * u.y;
        let basis = gi_tangent_basis(spot_dir);
        direction = basis * vec3f(sin_theta * cos(phi), sin_theta * sin(phi), cos_theta);
        solid_angle = GI_TWO_PI * (1.0 - cos_outer);
    } else {
        let z = u.x * 2.0 - 1.0;
        let r = sqrt(max(0.0, 1.0 - z * z));
        let phi = GI_TWO_PI * u.y;
        direction = vec3f(r * cos(phi), r * sin(phi), z);
        solid_angle = GI_SPHERE_PDF_4PI;
    }

    let origin = light.pos_radius.xyz;
    let hit = trace_scene_masked(origin, direction, LIGHT_RAY_TMIN, light.pos_radius.w, RAY_MASK, RAY_FLAG_NONE);
    if (!hit.hit) {
        light_samples[idx] = record;
        return;
    }
    let geo = hit_geometry(hit.instance_slot, hit.primitive, hit.bary);
    let world_pos = (hit.object_to_world * vec4f(geo.position, 1.0)).xyz;
    let cof = ray_cofactor_matrix(hit.object_to_world);
    var world_normal = cof * geo.normal;
    let len_n = length(world_normal);
    if (len_n <= 0.0) {
        light_samples[idx] = record;
        return;
    }
    world_normal = world_normal / len_n;
    if (dot(direction, world_normal) >= 0.0) {
        world_normal = -world_normal;
    }
    let material = materials[geo.material_index];
    var albedo = material.base_color.rgb * geo.color.rgb;
    if (material.tex_base_color != NO_TEXTURE) {
        albedo = albedo * textureSampleLevel(
            textures[material.tex_base_color],
            samplers[material.sampler_index],
            geo.uv,
            1.0,
        ).rgb;
    }
    var metallic = material.metallic;
    if (material.tex_metallic_roughness != NO_TEXTURE) {
        metallic = metallic * textureSampleLevel(
            textures[material.tex_metallic_roughness],
            samplers[material.sampler_index],
            geo.uv,
            1.0,
        ).b;
    }
    albedo = albedo * (1.0 - clamp(metallic, 0.0, 1.0));

    record.hit_pos = vec4f(world_pos, hit.t);
    record.hit_normal = vec4f(world_normal, solid_angle * f32(light_count));
    record.albedo = vec4f(albedo, 0.0);
    record.info = vec4u(light_index, 1u, 0u, 0u);
    light_samples[idx] = record;
}
