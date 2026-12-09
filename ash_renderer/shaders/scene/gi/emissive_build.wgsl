// 9.6.2 自发光三角形表重建（compute）：每线程一个对象槽，把该对象里"自发光材质"的三角形
// 逐条展开成世界空间的记录（p0 / e1 / e2 / 自发光辐亮度 + 面积），条数进 `counters[14]`。
//
// 为什么不做 CDF/前缀和：面积加权采样需要前缀和，而 naga 30 对 workgroup 聚合会发
// Offset/ArrayStride（9.5 defrag 的教训），单线程串扫 32768 条又是毫秒级。首版改为
// **均匀抽三角形 + 解析面积权重**（pdf = 1/(N·area)，估计量 = Le·N·area·cos/d²），
// 无 CDF、无前缀和、无额外屏障；代价是三角形面积差异大时方差高，A/B 与是否补 CDF
// 记在 9.6.5 的读数里（施工记录 9.6.2 有裁决说明）。
//
// 11.8.7 增量表：静态收敛文档 §6-D4 指出"只场景变档"下这张表本可增量，但原实现每帧
// 全量扫 `object_capacity` 个对象。现在两种模式共用一个 kernel：
// - **全量**（`push.changed_count == 0`）：行为与 9.6.2 一致，只是额外把每个对象在表里
//   的区间写进 `b16 emissive_spans`（对象槽 → base/count），供增量帧原地覆盖。
// - **增量**（`push.changed_count > 0`）：线程 x 只处理 `push.slots[x]` 这一个对象槽，
//   按它自己的 span 原地重写三角形。纯模型矩阵变化不改变三角形条数，所以原地写即可；
//   条数对不上时把旧区间逐条置面积 0（洞无害：采样是均匀抽+面积权重，面积 0 贡献 0）
//   后追加到表尾并更新 span。
//
// 为什么区间表必须与三角形表**同帧槽配对**：两张表都是 `FrameRings`（每槽一份），而
// 装填顺序由各槽自己的 `counters[14]` 原子顺序决定，换个槽基址就变了。所以 span 也按
// 帧槽存一份，读写的永远是同一帧槽内自洽的那一对。
//
// 接口：
// - set0：GI 集（b8 计数 / b12 自发光表 / b16 自发光区间）
// - set1：实例表（b0 对象 / b1 模型矩阵 / b2 材质环）
// - set2：光线求交集（b1 顶点池 / b2 索引池；不读 TLAS）
// - set3：bindless 贴图（b0 贴图 / b1 采样器，自发光贴图）
// - push（immediate，56B）：对象表容量 / 变更对象数 / 变更对象槽（12 个）
//
// 11.8.7 第 2 项：增量帧顺带把**每个变更对象的世界包围球**写进 `b17 patch_dirty`
// （xyz = 中心，w = 半径+补边），给 estimation 的邻域门用。全量帧不写（`scene_gate.x = 0`
// 让 estimation 整段忽略这张表）。
enable wgpu_ray_query;
enable wgpu_binding_array;
// #import gi_cell
// #import gi_emissive
// #import instance
// #import raytracing

@group(0) @binding(8) var<storage, read_write> counters: array<atomic<u32>, 16>;
@group(0) @binding(9) var<uniform> gi: GiUniforms;
@group(0) @binding(17) var<storage, read_write> patch_dirty: array<vec4f>;
@group(0) @binding(12) var<storage, read_write> emissive_triangles: array<EmissiveTriangle>;
@group(0) @binding(16) var<storage, read_write> emissive_spans: array<vec4u>;
@group(1) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(1) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(1) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(2) @binding(0) var scene_tlas: acceleration_structure;
@group(2) @binding(1) var<storage, read> vertices: array<f32>;
@group(2) @binding(2) var<storage, read> indices: array<u32>;
@group(3) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(3) @binding(1) var samplers: binding_array<sampler>;

var<immediate> push: PushEmissiveBuild;
struct PushEmissiveBuild {
    object_capacity: u32,
    /// 0 = 全量重建；> 0 = 只处理 `slots[0..changed_count]` 这些对象槽（原地覆盖）。
    changed_count: u32,
    slots: array<u32, 12>,
}

const CHANGED_SLOT_CAPACITY: u32 = 12u;

/// 该对象是否为自发光材质（纯因子与贴图都为零 = 不发光，Sponza 的绝大多数材质走这里）。
fn is_emissive(material: MaterialRecord) -> bool {
    return any(material.emissive.rgb > vec3f(0.0)) || material.tex_emissive != NO_TEXTURE;
}

/// 世界空间三角形 + 面积；退化三角形（面积 0）返回 area <= 0。
struct Triangle {
    p0: vec3f,
    e1: vec3f,
    e2: vec3f,
    area: f32,
}

fn load_triangle(object: ObjectRecord, model: mat4x4f, t: u32) -> Triangle {
    let base = object.first_index + t * 3u;
    let i0 = indices[base] + object.vertex_base;
    let i1 = indices[base + 1u] + object.vertex_base;
    let i2 = indices[base + 2u] + object.vertex_base;
    let o0 = i0 * RAY_VERTEX_STRIDE_F32;
    let o1 = i1 * RAY_VERTEX_STRIDE_F32;
    let o2 = i2 * RAY_VERTEX_STRIDE_F32;
    let p0 = (model * vec4f(vec3f(vertices[o0], vertices[o0 + 1u], vertices[o0 + 2u]), 1.0)).xyz;
    let p1 = (model * vec4f(vec3f(vertices[o1], vertices[o1 + 1u], vertices[o1 + 2u]), 1.0)).xyz;
    let p2 = (model * vec4f(vec3f(vertices[o2], vertices[o2 + 1u], vertices[o2 + 2u]), 1.0)).xyz;
    let e1 = p1 - p0;
    let e2 = p2 - p0;
    var result: Triangle;
    result.p0 = p0;
    result.e1 = e1;
    result.e2 = e2;
    result.area = 0.5 * length(cross(e1, e2));
    return result;
}

/// 自发光辐亮度：材质因子 × 贴图（UV 取三顶点平均，三角形小时足够）。
fn load_radiance(material: MaterialRecord, object: ObjectRecord, t: u32) -> vec3f {
    var radiance = material.emissive.rgb;
    if (material.tex_emissive != NO_TEXTURE) {
        let base = object.first_index + t * 3u;
        let o0 = (indices[base] + object.vertex_base) * RAY_VERTEX_STRIDE_F32;
        let o1 = (indices[base + 1u] + object.vertex_base) * RAY_VERTEX_STRIDE_F32;
        let o2 = (indices[base + 2u] + object.vertex_base) * RAY_VERTEX_STRIDE_F32;
        let uv = (vec2f(vertices[o0 + 6u], vertices[o0 + 7u])
            + vec2f(vertices[o1 + 6u], vertices[o1 + 7u])
            + vec2f(vertices[o2 + 6u], vertices[o2 + 7u])) / 3.0;
        radiance = radiance * textureSampleLevel(
            textures[material.tex_emissive],
            samplers[material.sampler_index],
            uv,
            0.0,
        ).rgb;
    }
    return radiance;
}

/// 数一遍有效三角形（面积非零）。
fn count_valid(object: ObjectRecord, model: mat4x4f, triangle_count: u32) -> u32 {
    var valid_count = 0u;
    for (var t = 0u; t < triangle_count; t = t + 1u) {
        if (load_triangle(object, model, t).area > 0.0) {
            valid_count = valid_count + 1u;
        }
    }
    return valid_count;
}

/// 从 `base_slot` 起连续写 `valid_count` 条；池满即停（超限截断，计数已按整批加过）。
fn write_valid(
    object: ObjectRecord,
    model: mat4x4f,
    material: MaterialRecord,
    triangle_count: u32,
    base_slot: u32,
) {
    var cursor = 0u;
    for (var t = 0u; t < triangle_count; t = t + 1u) {
        let tri = load_triangle(object, model, t);
        if (!(tri.area > 0.0)) {
            continue;
        }
        let slot = base_slot + cursor;
        cursor = cursor + 1u;
        if (slot >= GI_EMISSIVE_CAPACITY) {
            return;
        }
        var record: EmissiveTriangle;
        record.p0 = vec4f(tri.p0, tri.area);
        record.e1 = vec4f(tri.e1, 0.0);
        record.e2 = vec4f(tri.e2, 0.0);
        record.emissive = vec4f(load_radiance(material, object, t), 0.0);
        emissive_triangles[slot] = record;
    }
}

/// 对象的世界包围球（xyz = 中心，w = 半径 + 补边），写进 `patch_dirty[slot_index]`。
///
/// 局部 AABB 由对象表记录给出（`row_scan` 存的是网格局部盒），世界化用
/// "半径 ≤ 半对角 × 最大缩放"的保守估计：宁可多覆盖几个 patch，不可漏掉旧阴影所在处。
/// 补边 = `max(2 体素, 0.5 m)`：体素边长随级联变大，粗级联下不多给就会被漏。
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
    let incremental = push.changed_count > 0u;
    var object_slot: u32;
    if (incremental) {
        if (gid.x >= min(push.changed_count, CHANGED_SLOT_CAPACITY)) {
            return;
        }
        object_slot = push.slots[gid.x];
        if (object_slot >= push.object_capacity) {
            return;
        }
    } else {
        object_slot = gid.x;
        if (object_slot >= push.object_capacity) {
            return;
        }
    }

    let object = objects[object_slot];
    let span = emissive_spans[object_slot];
    let material = materials[object.material_index];

    if (incremental) {
        // 脏球先写：后面几条早退（非自发光/防御路径）同样需要它——几何变了的对象
        // 即使不发光，它的遮挡关系变了，邻域 patch 一样要重估。
        write_dirty_sphere(gid.x, object, models[object_slot]);
        // 常态：非自发光对象也会进变更集（模型矩阵改动不区分材质），span 为空即空转。
        if (span.y == 0u) {
            return;
        }
        if (object.index_count < 3u || !is_emissive(material)) {
            // 不该发生（纯变换变化不改拓扑），防御：旧区间作废，避免陈旧位置继续发光。
            for (var i = 0u; i < span.y; i = i + 1u) {
                let slot = span.x + i;
                if (slot < GI_EMISSIVE_CAPACITY) {
                    emissive_triangles[slot].p0.w = 0.0;
                }
            }
            emissive_spans[object_slot] = vec4u(0u);
            return;
        }
        let triangle_count = object.index_count / 3u;
        let model = models[object_slot];
        let valid_count = count_valid(object, model, triangle_count);
        if (valid_count == span.y) {
            // 纯变换：原地覆盖同一批槽位（条数与顺序都由同一 `t` 循环决定）。
            write_valid(object, model, material, triangle_count, span.x);
            return;
        }
        // 防御路径：条数变了 → 旧区间逐条置面积 0（洞无害），新三角形追加到表尾。
        for (var i = 0u; i < span.y; i = i + 1u) {
            let slot = span.x + i;
            if (slot < GI_EMISSIVE_CAPACITY) {
                emissive_triangles[slot].p0.w = 0.0;
            }
        }
        if (valid_count == 0u) {
            emissive_spans[object_slot] = vec4u(0u);
            return;
        }
        let base_slot = atomicAdd(&counters[14], valid_count);
        emissive_spans[object_slot] = vec4u(base_slot, valid_count, 0u, 0u);
        write_valid(object, model, material, triangle_count, base_slot);
        return;
    }

    // ---- 全量重建 ----
    if (object.index_count < 3u || !is_emissive(material)) {
        emissive_spans[object_slot] = vec4u(0u);
        return;
    }
    let model = models[object_slot];
    let triangle_count = object.index_count / 3u;

    // 第一遍：只数有效三角形（面积为零的退化三角形跳过）。
    //
    // 9.10 对照修正：原实现对**每个**三角形各做一次全局 `atomicAdd(&counters[14], 1u)`，
    // 于是保留集合取决于线程调度顺序——超过 GI_EMISSIVE_CAPACITY 时，每帧留下的子集不同，
    // 自发光照明整片抖（Unity 在 `EmissiveTriangleAddition.compute:32-33` 里按线程组聚合
    // 一次计数，这里按对象聚合——本实现一个线程一个对象）。
    let valid_count = count_valid(object, model, triangle_count);
    if (valid_count == 0u) {
        emissive_spans[object_slot] = vec4u(0u);
        return;
    }
    // 一次预留连续区间：同一对象的三角形在表里连续，池满时留下的是稳定前缀。
    let base_slot = atomicAdd(&counters[14], valid_count);
    emissive_spans[object_slot] = vec4u(base_slot, valid_count, 0u, 0u);
    write_valid(object, model, material, triangle_count, base_slot);
}
