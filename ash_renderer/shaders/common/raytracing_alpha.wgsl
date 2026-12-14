// 带 MASK 材质 candidate alpha test 的射线求交片段（供绑定了 materials / textures / samplers 的
// GI compute shader 导入，在 `// #import raytracing` 之后展开）。
//
// 不透明实例在 TLAS 实例 flags 中携带 INSTANCE_FORCE_OPAQUE，硬件直接提交不进 candidate 循环；
// 仅 ALPHA_MODE_MASK（树冠/栅栏）携带 INSTANCE_FORCE_NO_OPAQUE，命中候选三角形时采样 mip 2
// alpha 并与 alpha_cutoff 比对，决定确认命中或继续穿透。

const RAY_FLAG_NONE: u32 = 0u;
const RAY_FLAG_TERMINATE_ON_FIRST_HIT: u32 = 4u;
const RAY_INTERSECTION_TRIANGLE: u32 = 1u;

fn trace_scene_masked(
    origin: vec3f,
    dir: vec3f,
    tmin: f32,
    tmax: f32,
    mask: u32,
    ray_flags: u32,
) -> SceneHit {
    var q: ray_query;
    rayQueryInitialize(&q, scene_tlas, RayDesc(ray_flags, mask, tmin, tmax, origin, dir));
    while (rayQueryProceed(&q)) {
        let cand = rayQueryGetCandidateIntersection(&q);
        if (cand.kind == RAY_INTERSECTION_TRIANGLE) {
            let geo = hit_geometry(cand.instance_custom_data, cand.primitive_index, cand.barycentrics);
            let mat = materials[geo.material_index];
            var alpha = mat.base_color.a * geo.color.a;
            if (mat.tex_base_color != NO_TEXTURE) {
                alpha = alpha * textureSampleLevel(
                    textures[mat.tex_base_color],
                    samplers[mat.sampler_index],
                    geo.uv,
                    2.0,
                ).a;
            }
            if (alpha >= mat.alpha_cutoff) {
                rayQueryConfirmIntersection(&q);
            }
        }
    }
    let inter = rayQueryGetCommittedIntersection(&q);
    rayQueryTerminate(&q);
    var out: SceneHit;
    out.hit = inter.kind != 0u;
    out.t = inter.t;
    out.instance_slot = inter.instance_custom_data;
    out.primitive = inter.primitive_index;
    out.bary = inter.barycentrics;
    out.front_face = inter.front_face;
    out.object_to_world = inter.object_to_world;
    return out;
}

fn trace_occluded_masked(origin: vec3f, dir: vec3f, tmin: f32, tmax: f32, mask: u32) -> bool {
    return trace_scene_masked(origin, dir, tmin, tmax, mask, RAY_FLAG_TERMINATE_ON_FIRST_HIT).hit;
}
