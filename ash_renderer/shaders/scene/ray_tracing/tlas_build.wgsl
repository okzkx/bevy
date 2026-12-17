// TLAS 实例数组组装（compute 单入口，只用 set0 实例表）：每线程处理一条在场行，
// 将变换 / 槽号 / mask / 实例标志 / BLAS 地址写进本帧槽 TLAS 实例数组（64B/条）。
//
// 材质透光规则：
// - ALPHA_MODE_BLEND（玻璃/半透明）：写 0 地址排除出 TLAS（光线无遮挡穿透）；
// - ALPHA_MODE_MASK（树冠/栅栏）：`mask_alpha_test != 0` 时设 FORCE_NO_OPAQUE（由射线求交做
//   candidate alpha test），否则设 FORCE_OPAQUE；
// - ALPHA_MODE_OPAQUE：设 FORCE_OPAQUE（硬件全速遍历，不触发 candidate 回调）。
// #import core/instance

@group(0) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(0) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(0) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(0) @binding(4) var<storage, read> presence: array<u32>;
@group(0) @binding(10) var<storage, read> blas_address: array<vec2<u32>>;
@group(0) @binding(11) var<storage, read_write> tlas_instances: array<TlasInstance>;

struct TlasInstance {
    transform: array<vec4f, 3>,
    custom_index_mask: u32,
    sbt_offset_flags: u32,
    address_lo: u32,
    address_hi: u32,
}

// VkGeometryInstanceFlagBitsKHR：双面参与 + 不透明/非不透明覆盖。
const INSTANCE_TRIANGLE_FACING_CULL_DISABLE: u32 = 1u;
const INSTANCE_FORCE_OPAQUE: u32 = 4u;
const INSTANCE_FORCE_NO_OPAQUE: u32 = 8u;

var<immediate> push: PushTlasBuild;
struct PushTlasBuild {
    count: u32,
    mask_alpha_test: u32,
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= push.count) {
        return;
    }
    let slot = presence[i];
    let obj = objects[slot];
    let mat = materials[obj.material_index];

    var out: TlasInstance;
    out.custom_index_mask = (slot & 0x00FFFFFFu) | (0xFFu << 24u);

    if (material_is_transparent(mat)) {
        // 半透明/玻璃从 TLAS 剔除（空 BLAS 地址按 Vulkan 规范跳过求交，零遮挡，省掉矩阵读取与转置）。
        out.transform[0] = vec4f(0.0);
        out.transform[1] = vec4f(0.0);
        out.transform[2] = vec4f(0.0);
        out.sbt_offset_flags = 0u;
        out.address_lo = 0u;
        out.address_hi = 0u;
        tlas_instances[i] = out;
        return;
    }

    let m = models[slot];
    out.transform[0] = vec4f(m[0].x, m[1].x, m[2].x, m[3].x);
    out.transform[1] = vec4f(m[0].y, m[1].y, m[2].y, m[3].y);
    out.transform[2] = vec4f(m[0].z, m[1].z, m[2].z, m[3].z);

    var flags = INSTANCE_TRIANGLE_FACING_CULL_DISABLE | INSTANCE_FORCE_OPAQUE;
    if (mat.alpha_mode == ALPHA_MODE_MASK && push.mask_alpha_test != 0u) {
        flags = INSTANCE_TRIANGLE_FACING_CULL_DISABLE | INSTANCE_FORCE_NO_OPAQUE;
    }
    out.sbt_offset_flags = flags << 24u;
    let addr = blas_address[slot];
    out.address_lo = addr.x;
    out.address_hi = addr.y;
    tlas_instances[i] = out;
}
