// 光源侧采样清单（compute）：按灯类型执行重要采样——点光均匀球面（Ω = 4π），
// 聚光按外锥角立体角均匀采锥（Ω = 2π(1 - cos θ_outer)），支持 MASK 透明裁切。
//
// 多灯调度与分层：
// - 每帧旋转起始灯号 `(frame · sample_count) mod light_count`，消除灯数超清单长度时的永久丢灯；
// - 清单长度 ≥ 灯数时按该灯本帧实际槽数写无偏权重 `Ω · sample_count / slots_for_light`（单帧零取模偏置）；
// - 清单长度 < 灯数时按跨帧均匀轮转写 `Ω · light_count`；
// - 同灯内各条样本共享同一灯种子并在 R2 序列取连续下标，实现球面/锥面低差异分层。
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

const LIGHT_RAY_TMIN: f32 = 0.01;

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let idx = gid.x;
    let sample_count = push.sample_count;
    if (idx >= sample_count) {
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
    // 跨帧旋转起始灯号，防止 light_count > sample_count 时后段光源永久漏采；
    // 先分别对 light_count 取模再相乘，避免长运行后 u32 乘法溢出破坏周期均匀性。
    let base = ((gi.frame.x % light_count) * (sample_count % light_count)) % light_count;
    let light_index = (base + idx) % light_count;
    let light = gi_lights[light_index];
    if (light.pos_radius.w <= 0.0) {
        light_samples[idx] = record;
        return;
    }

    let q = sample_count / light_count;
    let r = sample_count % light_count;
    let mod_idx = idx % light_count;
    let slots_for_light = select(q, q + 1u, mod_idx < r);
    let local_rank = idx / light_count;
    // 清单覆盖全部灯时用精确槽比例消除取模亮度偏置；灯数超过清单时依赖跨帧旋转保持无偏。
    let light_weight = select(
        f32(light_count),
        f32(sample_count) / f32(max(slots_for_light, 1u)),
        sample_count >= light_count,
    );

    // 同灯共享 Cranley-Patterson 种子并按连续 R2 下标分层，跨帧按单灯最大步进无重叠推进。
    let per_light_stride = (sample_count + light_count - 1u) / light_count;
    let qmc_index = (gi.frame.x % GI_R2_PERIOD) * per_light_stride + local_rank;
    var rng = gi_r2_init(low_bias_hash_32(light_index ^ 0x9E3779B9u), qmc_index);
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
        let phi = TWO_PI * u.y;
        let basis = gi_tangent_basis(spot_dir);
        direction = basis * vec3f(sin_theta * cos(phi), sin_theta * sin(phi), cos_theta);
        solid_angle = TWO_PI * (1.0 - cos_outer);
    } else {
        let z = u.x * 2.0 - 1.0;
        let r_xy = sqrt(max(0.0, 1.0 - z * z));
        let phi = TWO_PI * u.y;
        direction = vec3f(r_xy * cos(phi), r_xy * sin(phi), z);
        solid_angle = FOUR_PI;
    }

    let origin = light.pos_radius.xyz;
    let hit = trace_scene_masked(origin, direction, LIGHT_RAY_TMIN, light.pos_radius.w, RAY_MASK, RAY_FLAG_NONE);
    if (!hit.hit) {
        light_samples[idx] = record;
        return;
    }
    let geo = hit_geometry(hit.instance_slot, hit.primitive, hit.bary);
    let material = materials[geo.material_index];
    // 命中单面网格背面时判为无效样本（record.info.y 保持 0），避免灯穿墙在墙内生成虚假 VPL。
    let valid_face = hit.front_face || ((material.flags & MATERIAL_FLAG_DOUBLE_SIDED) != 0u);
    if (!valid_face) {
        light_samples[idx] = record;
        return;
    }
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
    let mip = clamp(2.0 + log2(max(hit.t, 0.25)), 1.5, 6.0);
    var albedo = material.base_color.rgb * geo.color.rgb;
    if (material.tex_base_color != NO_TEXTURE) {
        albedo = albedo * textureSampleLevel(
            textures[material.tex_base_color],
            samplers[material.sampler_index],
            geo.uv,
            mip,
        ).rgb;
    }
    var metallic = material.metallic;
    if (material.tex_metallic_roughness != NO_TEXTURE) {
        metallic = metallic * textureSampleLevel(
            textures[material.tex_metallic_roughness],
            samplers[material.sampler_index],
            geo.uv,
            mip,
        ).b;
    }
    albedo = min(albedo * (1.0 - clamp(metallic, 0.0, 1.0)), vec3f(0.97));

    record.hit_pos = vec4f(world_pos, hit.t);
    record.hit_normal = vec4f(world_normal, solid_angle * light_weight);
    record.albedo = vec4f(albedo, 0.0);
    record.info = vec4u(light_index, 1u, 0u, 0u);
    light_samples[idx] = record;
}
