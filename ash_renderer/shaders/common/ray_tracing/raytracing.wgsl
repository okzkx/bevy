// 射线求交公共片段：所有 ray query 调用收在这一份片段里，换后端只换它 +
// render/passes/ray_tracing/ 的宿主模块。入口文件须自带 `enable wgpu_ray_query;`（#import 是文本展开，
// enable 不能进片段），并声明本片段引用的全局名（名字即契约）：
//   scene_tlas: acceleration_structure —— 本帧槽 TLAS
//   objects: array<ObjectRecord>       —— 对象表（记录定义在 common/core/instance.wgsl）
//   vertices: array<f32>               —— 顶点池（36B 交错 = 9×f32/顶点：pos3+norm3+uv2+color1）
//   indices: array<u32>                —— 索引池
//
// 命中只回"三角形编号"：顶点属性一律回池取（BLAS 不是几何副本）。对象记录的
// first_index 是索引池下标、vertex_base 是 36B 单位，与宿主 MeshSlot 同语义。
// #import core/instance

// 射线实例掩码：全实例可见（与 TLAS 构建写入的 0xFF 匹配）。
const RAY_MASK: u32 = 0xFFu;
// SpvRayFlagsOpaqueKHR：覆盖实例级 FORCE_NO_OPAQUE，供不做 candidate alpha test 的调试射线直接提交。
const RAY_FLAG_OPAQUE: u32 = 1u;

// 一条射线的命中结果。未命中时 hit = false，其余字段无意义。
struct SceneHit {
    hit: bool,
    // 命中距离（世界单位，沿 dir 的 t）。dir 归一化时即世界距离。
    t: f32,
    // 实例槽号（宿主写进 instanceCustomIndex 的值，不是 TLAS 数组下标）。
    instance_slot: u32,
    // 几何内的三角形序号（一网格一几何，直接是网格三角形号）。
    primitive: u32,
    // Vulkan 三角形重心坐标：xy 是顶点 1/2 的权重，顶点 0 的权重 = 1 - x - y。
    bary: vec2f,
    front_face: bool,
    // 实例的 模型 → 世界 变换（ray query 自带，TLAS 实例记录里的 3×4）。
    object_to_world: mat4x3f,
}

// 命中三角形的顶点属性（模型局部空间）。
struct HitGeometry {
    position: vec3f,
    normal: vec3f,
    // 三角形几何面法线（模型局部空间、未归一化、未定向）：缓存查表用，与屏幕播种的平面法线同源。
    face_normal: vec3f,
    uv: vec2f,
    // 顶点色线性乘子（COLOR_0，unorm8x4 解包；缺席为白 1,1,1,1）。
    color: vec4f,
    // 对象记录的材质环下标。
    material_index: u32,
}

// 将已提交的硬件求交结果统一解包为 SceneHit（trace_scene 与 trace_scene_masked 共用）。
fn unpack_scene_hit(inter: RayIntersection) -> SceneHit {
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

// 打一条射线（所有几何按不透明直接提交，包括带 INSTANCE_FORCE_NO_OPAQUE 的 MASK 实例，
// 避免无 candidate 循环的调试视图里镂空树叶/帷幔隐身）；mask 与实例 mask 按位与（实例恒 0xFF）。
fn trace_scene(origin: vec3f, dir: vec3f, tmin: f32, tmax: f32, mask: u32) -> SceneHit {
    var q: ray_query;
    rayQueryInitialize(&q, scene_tlas, RayDesc(RAY_FLAG_OPAQUE, mask, tmin, tmax, origin, dir));
    while (rayQueryProceed(&q)) {}
    let inter = rayQueryGetCommittedIntersection(&q);
    rayQueryTerminate(&q);
    return unpack_scene_hit(inter);
}

// 命中重建：对象记录 → 三索引 → 三顶点 → 重心插值。读对象表与两个池（storage）。
fn hit_geometry(instance_slot: u32, primitive: u32, bary: vec2f) -> HitGeometry {
    let rec = objects[instance_slot];
    let base = rec.first_index + primitive * 3u;
    let i0 = indices[base] + rec.vertex_base;
    let i1 = indices[base + 1u] + rec.vertex_base;
    let i2 = indices[base + 2u] + rec.vertex_base;
    let o0 = i0 * RAY_VERTEX_STRIDE_F32;
    let o1 = i1 * RAY_VERTEX_STRIDE_F32;
    let o2 = i2 * RAY_VERTEX_STRIDE_F32;
    let w = 1.0 - bary.x - bary.y;
    let p0 = vec3f(vertices[o0], vertices[o0 + 1u], vertices[o0 + 2u]);
    let p1 = vec3f(vertices[o1], vertices[o1 + 1u], vertices[o1 + 2u]);
    let p2 = vec3f(vertices[o2], vertices[o2 + 1u], vertices[o2 + 2u]);
    let n0 = vec3f(vertices[o0 + 3u], vertices[o0 + 4u], vertices[o0 + 5u]);
    let n1 = vec3f(vertices[o1 + 3u], vertices[o1 + 4u], vertices[o1 + 5u]);
    let n2 = vec3f(vertices[o2 + 3u], vertices[o2 + 4u], vertices[o2 + 5u]);
    let uv0 = vec2f(vertices[o0 + 6u], vertices[o0 + 7u]);
    let uv1 = vec2f(vertices[o1 + 6u], vertices[o1 + 7u]);
    let uv2 = vec2f(vertices[o2 + 6u], vertices[o2 + 7u]);
    let c0 = unpack4x8unorm(bitcast<u32>(vertices[o0 + 8u]));
    let c1 = unpack4x8unorm(bitcast<u32>(vertices[o1 + 8u]));
    let c2 = unpack4x8unorm(bitcast<u32>(vertices[o2 + 8u]));
    var g: HitGeometry;
    // OpRayQueryGetIntersectionBarycentricsKHR 原样返回顶点 1/2 的权重；位置、法线与 UV
    // 必须共用 (1-x-y, x, y)。错位会让阴影与多跳查表访问同一三角形上的另一个位置。
    g.position = p0 * w + p1 * bary.x + p2 * bary.y;
    // 插值后不归一化由调用方决定（法线插值本身就是近似的）
    g.normal = n0 * w + n1 * bary.x + n2 * bary.y;
    g.face_normal = cross(p1 - p0, p2 - p0);
    g.uv = uv0 * w + uv1 * bary.x + uv2 * bary.y;
    g.color = c0 * w + c1 * bary.x + c2 * bary.y;
    g.material_index = rec.material_index;
    return g;
}

// 轻量透明裁切候选命中属性：只取材质号、UV 与顶点色 alpha，省掉 67% 顶点池读取与叉乘。
struct HitAlphaSample {
    material_index: u32,
    uv: vec2f,
    alpha: f32,
}

fn hit_alpha_sample(instance_slot: u32, primitive: u32, bary: vec2f) -> HitAlphaSample {
    let rec = objects[instance_slot];
    let base = rec.first_index + primitive * 3u;
    let o0 = (indices[base] + rec.vertex_base) * RAY_VERTEX_STRIDE_F32;
    let o1 = (indices[base + 1u] + rec.vertex_base) * RAY_VERTEX_STRIDE_F32;
    let o2 = (indices[base + 2u] + rec.vertex_base) * RAY_VERTEX_STRIDE_F32;
    let w = 1.0 - bary.x - bary.y;
    let uv0 = vec2f(vertices[o0 + 6u], vertices[o0 + 7u]);
    let uv1 = vec2f(vertices[o1 + 6u], vertices[o1 + 7u]);
    let uv2 = vec2f(vertices[o2 + 6u], vertices[o2 + 7u]);
    let a0 = unpack4x8unorm(bitcast<u32>(vertices[o0 + 8u])).a;
    let a1 = unpack4x8unorm(bitcast<u32>(vertices[o1 + 8u])).a;
    let a2 = unpack4x8unorm(bitcast<u32>(vertices[o2 + 8u])).a;
    return HitAlphaSample(
        rec.material_index,
        uv0 * w + uv1 * bary.x + uv2 * bary.y,
        a0 * w + a1 * bary.x + a2 * bary.y,
    );
}

// 非均匀缩放安全的余子式矩阵（det 符号校正，等价 transpose(inverse(M)) 的方向保真版）。
fn ray_cofactor_matrix(m: mat4x3f) -> mat3x3f {
    let c0 = cross(m[1], m[2]);
    let c1 = cross(m[2], m[0]);
    let c2 = cross(m[0], m[1]);
    let det = dot(m[0], c0);
    let s = select(1.0, -1.0, det < 0.0);
    return mat3x3f(c0 * s, c1 * s, c2 * s);
}

// 命中点世界法线：使用伴随余子矩阵保真变换，避免非均匀缩放实例法线倾斜。
fn hit_world_normal(hit: SceneHit) -> vec3f {
    let g = hit_geometry(hit.instance_slot, hit.primitive, hit.bary);
    return ray_cofactor_matrix(hit.object_to_world) * g.normal;
}
