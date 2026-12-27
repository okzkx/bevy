// 带 MASK 材质 candidate alpha test 的射线求交片段（供绑定了 materials / textures / samplers 的
// 光追着色器导入）。
//
// 不透明实例在 TLAS 中携带 INSTANCE_FORCE_OPAQUE，硬件直接提交不进 candidate 循环；
// 仅 ALPHA_MODE_MASK（树冠/栅栏）携带 INSTANCE_FORCE_NO_OPAQUE，按指定 mip 采样 alpha 决定命中或穿透。
// #import ray_tracing/raytracing

const RAY_FLAG_NONE: u32 = 0u;
const RAY_FLAG_TERMINATE_ON_FIRST_HIT: u32 = 4u;
const RAY_INTERSECTION_TRIANGLE: u32 = 1u;

// 带距离自适应 mip 上限（0..mip_lod）alpha test 的硬件射线求交：
// 拾取传 mip_lod = 0.0 恒采 mip 0；GI/阴影传 mip_lod = 2.0，近距细铁丝网/树叶落 mip 0 防糊穿，远距平滑升至 mip 2。
fn trace_scene_masked_lod(
    origin: vec3f,
    dir: vec3f,
    tmin: f32,
    tmax: f32,
    mask: u32,
    ray_flags: u32,
    mip_lod: f32,
) -> SceneHit {
    var q: ray_query;
    rayQueryInitialize(&q, scene_tlas, RayDesc(ray_flags, mask, tmin, tmax, origin, dir));
    while (rayQueryProceed(&q)) {
        let cand = rayQueryGetCandidateIntersection(&q);
        if (cand.kind == RAY_INTERSECTION_TRIANGLE) {
            let sample = hit_alpha_sample(cand.instance_custom_data, cand.primitive_index, cand.barycentrics);
            let mat = materials[sample.material_index];
            var alpha = mat.base_color.a * sample.alpha;
            if (mat.tex_base_color != NO_TEXTURE) {
                let adaptive_mip = clamp(log2(max(cand.t * 0.25, 1.0)), 0.0, mip_lod);
                alpha = alpha * textureSampleLevel(
                    textures[mat.tex_base_color],
                    samplers[mat.sampler_index],
                    sample.uv,
                    adaptive_mip,
                ).a;
            }
            if (alpha >= mat.alpha_cutoff) {
                rayQueryConfirmIntersection(&q);
            }
        }
    }
    let inter = rayQueryGetCommittedIntersection(&q);
    rayQueryTerminate(&q);
    return unpack_scene_hit(inter);
}

fn trace_scene_masked(
    origin: vec3f,
    dir: vec3f,
    tmin: f32,
    tmax: f32,
    mask: u32,
    ray_flags: u32,
) -> SceneHit {
    return trace_scene_masked_lod(origin, dir, tmin, tmax, mask, ray_flags, 2.0);
}

fn trace_occluded_masked(origin: vec3f, dir: vec3f, tmin: f32, tmax: f32, mask: u32) -> bool {
    return trace_scene_masked(origin, dir, tmin, tmax, mask, RAY_FLAG_TERMINATE_ON_FIRST_HIT).hit;
}
