// patch 级空间滤波（compute）：每活跃 patch 在本帧估计出的辐照度上，沿切平面按
// `radius_cells × 体素边长` 投若干抖动样本，用只读查表取邻居 patch 的辐照度，
// 按 `1 − |jitter|/√2` 归一化混合后写 `filtered_irradiance0`（b14）。
//
// 三条硬口径：
// 1. **不原地写**：读 `patch_irradiance{0,1}`（estimation 的本帧输出），写独立的 filtered 表。
//    同一 dispatch 里边写边读邻居，读到的值取决于工作组调度顺序——那是不可复现的噪声源。
// 2. **不把 rank 1 与刚分配的 patch 抹开**：它们身上只有 IBL 种子，铺开会污染整片表面；
//    自身与邻居都按同一条门槛（rank 0 且 `update_count ≥ 1`）筛。
// 3. **查不到的样本跳过**：累加器以自身值 × 权重 1 起头，因此一个邻居都没查到时输出与输入
//    逐位相同——不需要额外分支，也不会出现"归一化除零"。
//
// 线程 = 池容量（每线程一条 patch，空槽直接返回）。
//
// 接口：
// - set0 b0：帧 UBO（只保证与其它 compute 的集序一致，本文件不读它的字段）。
// - set1：GI 表（b0 cell→patch / b2 几何 / b3+b4 辐照度双份 / b5 统计 / b6 patch→cell /
//   b9 GI UBO / b14 输出）。
// - push（`var<immediate>`，24B）：开关 / 样本数 / 帧号 / 池容量 / 半径倍数。
// #import core/frame
// #import gi/cell
// #import gi/lookup
// #import gi/sampling

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<storage, read> cell_patch: array<u32>;
@group(1) @binding(2) var<storage, read> patch_geometry: array<PatchGeometry>;
@group(1) @binding(3) var<storage, read> patch_irradiance0: array<PatchIrradiance>;
@group(1) @binding(4) var<storage, read> patch_irradiance1: array<PatchIrradiance>;
@group(1) @binding(5) var<storage, read> patch_statistics: array<PatchStatistics>;
@group(1) @binding(6) var<storage, read> patch_cell: array<u32>;
@group(1) @binding(9) var<uniform> gi: GiUniforms;
@group(1) @binding(14) var<storage, read_write> filtered_irradiance0: array<PatchIrradiance>;
@group(1) @binding(18) var<storage, read> active_patches: array<u32>;
@group(1) @binding(19) var<storage, read> dispatch_args: array<u32, 16>;

// push 布局与 `src/render/passes/gi/filtering.rs` 的 `pack_spatial_filter_push` 一一对应。
struct PushSpatialFilter {
    // 0 = 直拷（A 与源逐位一致）；1 = 滤波。
    enabled: u32,
    // 每 patch 的抖动样本数（1..8）。
    taps: u32,
    // 帧号：抖动序列的样本起点偏移（同帧同 patch 确定）。
    frame_index: u32,
    // 池容量（`gi.volume.w` 的冗余副本，防越界读写）。
    capacity: u32,
    // 切平面采样半径（体素边长的倍数）。
    radius_cells: f32,
    // 对齐填充（保持 24B）。
    reserved: f32,
}
var<immediate> push: PushSpatialFilter;

// 抖动幅度上限：jitter 在 [-1,1]² 内，|jitter| ∈ [0, √2]。
const SPATIAL_JITTER_MAX: f32 = 1.41421356;

// 邻居样本被接受的门槛：已估计过即可（放行 rank 1 bounce patch 参与空间滤波，避免多跳抖动）。
fn neighbor_usable(statistics: PatchStatistics) -> bool {
    return statistics.update_count >= 1u;
}

// 读本帧 estimation 写的那份（奇偶由 GI UBO 的 frame.x 给出，与 estimation 同源）。
fn patch_irradiance_at(slot: u32) -> PatchIrradiance {
    if ((gi.frame.x & 1u) != 0u) {
        return patch_irradiance1[slot];
    }
    return patch_irradiance0[slot];
}

// 几何感知切平面抖动滤波：仅在同级联内搜索邻居，并施加对称切平面距离、法线点积
// 与距离衰减三重联合拒止，根治薄墙/拐角/屋檐跨面漏光；RNG 绑定稳定 cell_id。
fn spatial_filter(slot: u32, cell: u32, source: PatchIrradiance) -> PatchIrradiance {
    let geometry = patch_geometry[slot];
    let normal_raw = geometry.normal.xyz;
    let len_normal = length(normal_raw);
    if (len_normal <= 0.0) {
        return source;
    }
    let normal = normal_raw / len_normal;
    let position = geometry.position.xyz;
    let res = u32(gi.volume.y);
    let cascade = cell_cascade(cell, res);
    let voxel = voxel_size(gi.volume.x, cascade);
    let radius = clamp(push.radius_cells, 0.0, 2.0) * voxel;
    if (radius <= 0.0) {
        return source;
    }
    let basis = gi_tangent_basis(normal);
    let max_plane_dist = voxel * 0.35;
    let inv_plane_sigma = 1.0 / max(voxel * 0.15, 1e-3);
    // 全部邻居样本共用同一法线与级联，循环外算一次方向桶与级联偏移。
    let bucket = direction_to_bucket_index(normal, BUCKET_RESOLUTION);
    let cascade_offset = gi.cascade_offsets[cascade].xyz;
    let res_i = i32(res);

    var acc_l0 = source.l0.xyz;
    var acc_l1x = source.l1x.xyz;
    var acc_l1y = source.l1y.xyz;
    var acc_l1z = source.l1z.xyz;
    var weight_sum = 1.0;

    // 绑定稳定 cell_id 的确定性切平面采样核（不随 frame_index 随机换邻居，杜绝明暗边界体素 60 Hz 闪跳）。
    var rng = gi_r2_init(low_bias_hash_32(cell), 0u);
    let taps = clamp(push.taps, 1u, 8u);
    for (var i = 0u; i < taps; i = i + 1u) {
        let jitter = gi_r2_sample2(rng, i) * 2.0 - vec2f(1.0);
        gi_r2_next(&rng);
        let offset = basis * vec3f(jitter.x, jitter.y, 0.0);
        let tap_position = position + offset * radius;
        if (!is_inside_cascade(gi.target_pos.xyz, tap_position, voxel, res)) {
            continue;
        }
        let p_warped = voxel_warp_position(tap_position, normal, voxel);
        let pv = volume_position(p_warped, voxel, cascade_offset, res_i);
        let storage = volume_to_storage(pv, cascade_offset, res_i);
        let tap_cell = cell_index(cascade, storage, bucket, res);
        let neighbor_slot = cell_patch[tap_cell];
        if (neighbor_slot == INVALID_PATCH || neighbor_slot == slot) {
            continue;
        }
        if (!neighbor_usable(patch_statistics[neighbor_slot])) {
            continue;
        }
        let n_geo = patch_geometry[neighbor_slot];
        let n_raw = n_geo.normal.xyz;
        let n_len = length(n_raw);
        if (n_len <= 0.0) {
            continue;
        }
        let n_normal = n_raw / n_len;
        let n_dot = dot(normal, n_normal);
        if (n_dot < 0.75) {
            continue;
        }
        let delta = n_geo.position.xyz - position;
        let plane_dist = max(abs(dot(delta, normal)), abs(dot(delta, n_normal)));
        if (plane_dist > max_plane_dist) {
            continue;
        }
        let w_spatial = max(1.0 - length(jitter) / SPATIAL_JITTER_MAX, 0.0);
        let w_plane = exp(-plane_dist * inv_plane_sigma);
        let nd2 = n_dot * n_dot;
        let nd4 = nd2 * nd2;
        let w_normal = nd4 * nd4;
        let weight = w_spatial * w_plane * w_normal;
        if (weight <= 1e-4) {
            continue;
        }
        let neighbor = patch_irradiance_at(neighbor_slot);
        acc_l0 = acc_l0 + neighbor.l0.xyz * weight;
        acc_l1x = acc_l1x + neighbor.l1x.xyz * weight;
        acc_l1y = acc_l1y + neighbor.l1y.xyz * weight;
        acc_l1z = acc_l1z + neighbor.l1z.xyz * weight;
        weight_sum = weight_sum + weight;
    }

    var out: PatchIrradiance;
    out.l0 = vec4f(acc_l0 / weight_sum, source.l0.w);
    out.l1x = vec4f(acc_l1x / weight_sum, source.l1x.w);
    out.l1y = vec4f(acc_l1y / weight_sum, source.l1y.w);
    out.l1z = vec4f(acc_l1z / weight_sum, source.l1z.w);
    return out;
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let active_count = min(dispatch_args[3], push.capacity);
    if (gid.x >= active_count) {
        return;
    }
    let slot = active_patches[gid.x];
    if (slot >= push.capacity) {
        return;
    }
    let cell = patch_cell[slot];
    if (cell == INVALID_PATCH || cell_patch[cell] != slot) {
        return;
    }
    let source = patch_irradiance_at(slot);
    var out: PatchIrradiance = source;
    let statistics = patch_statistics[slot];
    if (push.enabled != 0u && neighbor_usable(statistics)) {
        out = spatial_filter(slot, cell, source);
    }
    filtered_irradiance0[slot] = out;
}
