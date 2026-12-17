// 单射线精确场景拾取（compute 单线程按需执行，平时零开销）：
// 点击屏幕瞬间派发 1 条线程，沿主相机射线对现役 TLAS 执行 inline ray query：
// - 不透明实例按硬件全速提交（TLAS 携带 INSTANCE_FORCE_OPAQUE）；
// - ALPHA_MODE_MASK（树叶/栏杆/帷幔）在 candidate 循环里按 mip 0 精确采样基础色贴图 alpha，
//   透明缝隙自动穿透到背后物体，实心叶片精准命中；
// - 命中后写出对象表稳定槽号、三角形序号、距离 t 与世界坐标到 32B 宿主可读缓冲。
//
// 接口：
// - set0（INSTANCE_SET_DESC）：b0 objects / b2 materials
// - set1（BINDLESS_TEXTURE_SET_DESC）：b0 textures / b1 samplers
// - set2（RAY_SCENE_SET_DESC）：b0 scene_tlas / b1 vertices / b2 indices
// - set3（RAY_PICK_SET_DESC）：b0 pick_out（8 × u32 = 32B）
// - push（32B）：origin_tmin（vec4f）+ dir_tmax（vec4f）
enable wgpu_ray_query;
enable wgpu_binding_array;
// #import core/instance
// #import ray_tracing/raytracing

@group(0) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(0) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(1) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(1) @binding(1) var samplers: binding_array<sampler>;
@group(2) @binding(0) var scene_tlas: acceleration_structure;
@group(2) @binding(1) var<storage, read> vertices: array<f32>;
@group(2) @binding(2) var<storage, read> indices: array<u32>;
@group(3) @binding(0) var<storage, read_write> pick_out: array<u32, 8>;

const PICK_RAY_FLAG_NONE: u32 = 0u;
const PICK_RAY_INTERSECTION_TRIANGLE: u32 = 1u;

struct PushRayPick {
    origin_tmin: vec4f,
    dir_tmax: vec4f,
}

var<immediate> push: PushRayPick;

@compute @workgroup_size(1)
fn cs_main() {
    let origin = push.origin_tmin.xyz;
    let tmin = push.origin_tmin.w;
    let dir = push.dir_tmax.xyz;
    let tmax = push.dir_tmax.w;

    var q: ray_query;
    rayQueryInitialize(&q, scene_tlas, RayDesc(PICK_RAY_FLAG_NONE, RAY_MASK, tmin, tmax, origin, dir));
    while (rayQueryProceed(&q)) {
        let cand = rayQueryGetCandidateIntersection(&q);
        if (cand.kind == PICK_RAY_INTERSECTION_TRIANGLE) {
            let sample = hit_alpha_sample(cand.instance_custom_data, cand.primitive_index, cand.barycentrics);
            let mat = materials[sample.material_index];
            var alpha = mat.base_color.a * sample.alpha;
            if (mat.tex_base_color != NO_TEXTURE) {
                alpha = alpha * textureSampleLevel(
                    textures[mat.tex_base_color],
                    samplers[mat.sampler_index],
                    sample.uv,
                    0.0,
                ).a;
            }
            if (alpha >= mat.alpha_cutoff) {
                rayQueryConfirmIntersection(&q);
            }
        }
    }
    let inter = rayQueryGetCommittedIntersection(&q);
    rayQueryTerminate(&q);
    let hit = unpack_scene_hit(inter);

    if (hit.hit) {
        let pos = origin + dir * hit.t;
        pick_out[0] = 1u;
        pick_out[1] = hit.instance_slot;
        pick_out[2] = hit.primitive;
        pick_out[3] = bitcast<u32>(hit.t);
        pick_out[4] = bitcast<u32>(pos.x);
        pick_out[5] = bitcast<u32>(pos.y);
        pick_out[6] = bitcast<u32>(pos.z);
        pick_out[7] = select(0u, 1u, hit.front_face);
    } else {
        pick_out[0] = 0u;
        pick_out[1] = 0u;
        pick_out[2] = 0u;
        pick_out[3] = 0u;
        pick_out[4] = 0u;
        pick_out[5] = 0u;
        pick_out[6] = 0u;
        pick_out[7] = 0u;
    }
}
