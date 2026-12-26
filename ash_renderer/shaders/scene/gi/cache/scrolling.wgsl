// 滚动释放（compute）：逐 Volume 体素检查 slot 身份，失效时摘除对应 16 个方向桶的 cell 映射。
//
// 环形瓦片无需搬运数据：世界体素到存储槽由 `common/gi/cell.wgsl` 的取模映射固定，
// 相机移动时仅需回收已滚出 Volume 边界的槽。
//
// 回收判据采用几何自校验：直接用 patch 自身几何记录反算 (级联球, 存储槽, 方向桶)，
// 与注册 cell 不一致即释放，同时覆盖环形回绕、级联降档与 defrag 搬移，无需在 UBO 存上一帧 offset。
//
// 接口：set0 b0 cell→patch / b2 patch 几何 / b6 patch→cell / b7 ring / b8 计数 / b9 GI UBO。
// dispatch 线程 = 级联数 × res³（每线程循环 16 桶）。
// #import gi/cell

@group(0) @binding(0) var<storage, read_write> cell_patch: array<u32>;
@group(0) @binding(2) var<storage, read> patch_geometry: array<PatchGeometry>;
@group(0) @binding(6) var<storage, read_write> patch_cell: array<u32>;
@group(0) @binding(7) var<storage, read_write> ring: array<atomic<u32>, 12>;
@group(0) @binding(8) var<storage, read_write> counters: array<atomic<u32>, 24>;
@group(0) @binding(9) var<uniform> gi: GiUniforms;

// 槽身份自校验：patch 记录的位置/法线必须仍然对得上它注册的 (级联, 存储槽, 方向桶)。
// - 位置滑出本级球判据（相机移开、或该点已进入更细的级）→ 释放；
// - 位置重建出来的存储槽与本槽不同（环形瓦片在相机移动后换了归属）→ 释放；
// - 法线方向桶不同（法线来源变化或槽被复用）→ 释放。
fn patch_identity_holds(
    geometry: PatchGeometry,
    cascade: u32,
    storage: vec3i,
    bucket: u32,
    offset: vec3i,
    voxel: f32,
    res: u32,
) -> bool {
    let position = geometry.position.xyz;
    if (!is_inside_cascade(gi.target_pos.xyz, position, voxel, res)) {
        return false;
    }
    let p_warped = voxel_warp_position(position, geometry.normal.xyz, voxel);
    let volume_pos = volume_position(p_warped, voxel, offset, i32(res));
    if (any(volume_to_storage(volume_pos, offset, i32(res)) != storage)) {
        return false;
    }
    return direction_to_bucket_index(geometry.normal.xyz, BUCKET_RESOLUTION) == bucket;
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let res = u32(gi.volume.y);
    let cascades = u32(gi.volume.z);
    let per_cascade = res * res * res;
    let index = gid.x;
    if (index >= per_cascade * cascades) {
        return;
    }
    let cascade = index / per_cascade;
    let plane = index % per_cascade;
    let storage = vec3i(
        i32(plane / (res * res)),
        i32((plane / res) % res),
        i32(plane % res),
    );
    let offset = gi.cascade_offsets[cascade].xyz;
    let voxel = voxel_size(gi.volume.x, cascade);
    var freed = 0u;
    for (var bucket = 0u; bucket < BUCKETS_PER_CELL; bucket = bucket + 1u) {
        let cell = cell_index(cascade, storage, bucket, res);
        let patch_index = cell_patch[cell];
        if (patch_index == INVALID_PATCH) {
            continue;
        }
        // 槽已被整理搬走（cell 仍指旧槽）：只清 cell 侧，别误清新位置的活 patch_index。
        if (patch_cell[patch_index] != cell) {
            cell_patch[cell] = INVALID_PATCH;
            continue;
        }
        if (patch_identity_holds(patch_geometry[patch_index], cascade, storage, bucket, offset, voxel, res)) {
            continue;
        }
        cell_patch[cell] = INVALID_PATCH;
        patch_cell[patch_index] = INVALID_PATCH;
        freed = freed + 1u;
    }
    if (freed > 0u) {
        atomicSub(&ring[1], freed);
        atomicAdd(&counters[2], freed);
    }
}
