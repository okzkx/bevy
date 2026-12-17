// 自发光三角形分块规划（compute，仅在场景/材质/变换脏帧执行）：
// 每线程处理一条在场实例 `presence[gid.x]`，把自发光对象的三角形按每块 64 条切分写入
// `emissive_chunks`（b16），累加 `dispatch_args[8]` 供 `emissive_build` 走 Indirect Dispatch。
// 同时为变更模型槽写入世界包围球到 `patch_dirty`（b17）。
// #import gi/cell
// #import gi/emissive
// #import core/instance

@group(0) @binding(9) var<uniform> gi: GiUniforms;
@group(0) @binding(16) var<storage, read_write> emissive_chunks: array<vec4u>;
@group(0) @binding(17) var<storage, read_write> patch_dirty: array<vec4f>;
@group(0) @binding(19) var<storage, read_write> dispatch_args: array<atomic<u32>, 16>;
@group(1) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(1) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(1) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(1) @binding(4) var<storage, read> presence: array<u32>;

var<immediate> push: PushEmissivePlan;
struct PushEmissivePlan {
    instance_count: u32,
    changed_count: u32,
    slots: array<u32, 12>,
}

const CHANGED_SLOT_CAPACITY: u32 = 12u;

fn is_emissive_material(material: MaterialRecord) -> bool {
    return any(material.emissive.rgb > vec3f(0.0)) || material.tex_emissive != NO_TEXTURE;
}

fn write_dirty_sphere(slot_index: u32, object: ObjectRecord, model: mat4x4f) {
    let local_center = (object.aabb_min.xyz + object.aabb_max.xyz) * 0.5;
    let half = (object.aabb_max.xyz - object.aabb_min.xyz) * 0.5;
    let center = (model * vec4f(local_center, 1.0)).xyz;
    let scale = max(max(length(model[0].xyz), length(model[1].xyz)), length(model[2].xyz));
    let margin = max(gi.volume.x * 2.0, 0.5);
    patch_dirty[slot_index] = vec4f(center, length(half) * scale + margin);
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    // 若带增量脏槽清单，前 changed_count 条线程顺带写邻域脏包围球。
    if (gid.x < min(push.changed_count, CHANGED_SLOT_CAPACITY)) {
        let dirty_slot = push.slots[gid.x];
        write_dirty_sphere(gid.x, objects[dirty_slot], models[dirty_slot]);
    }
    if (gid.x >= push.instance_count) {
        return;
    }
    let object_slot = presence[gid.x];
    let object = objects[object_slot];
    if (object.index_count < 3u) {
        return;
    }
    let material = materials[object.material_index];
    if (!is_emissive_material(material)) {
        return;
    }
    let tri_count = object.index_count / 3u;
    let chunks = (tri_count + GI_EMISSIVE_CHUNK_TRIS - 1u) / GI_EMISSIVE_CHUNK_TRIS;
    let base_chunk = atomicAdd(&dispatch_args[8], chunks);
    for (var c = 0u; c < chunks; c = c + 1u) {
        let idx = base_chunk + c;
        if (idx < GI_EMISSIVE_CHUNK_CAPACITY) {
            emissive_chunks[idx] = vec4u(object_slot, c * GI_EMISSIVE_CHUNK_TRIS, tri_count, 0u);
        } else {
            atomicAdd(&dispatch_args[11], 1u);
            break;
        }
    }
}
