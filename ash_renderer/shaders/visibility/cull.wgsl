// GPU 视锥剔除（compute 单入口）：对对象表逐实例做"世界包围盒 vs 主相机视锥六平面"保守求交，
// 写可见标记 marks[slot]（1 = 可见/相交，0 = 确定在外），由 build_indirect 消费为 instanceCount。
// 阴影剔除已完全解耦至独立单趟 `shadow_build.wgsl`，本着色器只服务主视图。
// #import core/instance

@group(0) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(0) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(0) @binding(3) var<storage, read_write> marks: array<u32>;
@group(0) @binding(9) var<storage, read_write> gap_marks: array<u32>;

var<immediate> push: PushCull;
struct PushCull {
    planes: array<vec4f, 6>,
    bound: u32,
    main_cull: u32,
}

fn aabb_outside(pl: vec4f, wmin: vec3f, wmax: vec3f) -> bool {
    let px = select(wmin.x, wmax.x, pl.x >= 0.0);
    let py = select(wmin.y, wmax.y, pl.y >= 0.0);
    let pz = select(wmin.z, wmax.z, pl.z >= 0.0);
    return pl.x * px + pl.y * py + pl.z * pz + pl.w < 0.0;
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let slot = gid.x;
    if slot >= push.bound {
        return;
    }
    let rec = objects[slot];
    let model = models[slot];
    var wmin = vec3f(1e30);
    var wmax = vec3f(-1e30);
    for (var k = 0u; k < 8u; k = k + 1u) {
        let p = (model * vec4f(aabb_corner(rec, k), 1.0)).xyz;
        wmin = min(wmin, p);
        wmax = max(wmax, p);
    }
    var visible = 1u;
    for (var p = 0u; p < 6u; p = p + 1u) {
        if aabb_outside(push.planes[p], wmin, wmax) {
            visible = 0u;
        }
    }
    marks[slot] = select(1u, visible, push.main_cull != 0u);
    gap_marks[slot] = 0u;
}
