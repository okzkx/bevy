// patch 级空间滤波（compute）：沿活跃 patch 切平面以确定性对称 8 邻核（`SYM_OFFSETS`）
// 按 `voxel * clamp(radius_cells, 0, 2.5)` 等距采样，叠加法线点积、切平面距离、置信度与相对方差权重归一化混合后写 `filtered_irradiance0`（b14）。
//
// 三条硬口径：
// 1. **不原地写**：读 `patch_irradiance{0,1}`（estimation 本帧输出），写独立的 filtered 表，
//    避免并发读写邻居引入调度序噪声。
// 2. **已估计门槛**：自身与邻居均要求 `update_count >= 1`（放行已估计的 rank 1，不把未估计的 IBL 种子铺开）。
// 3. **查不到的样本跳过**：累加器以自身值 × 权重 1 起头，无可用邻居时输出与输入逐位相同且无除零风险。
//
// 调度：按紧凑活跃表 `active_patches` 间接派发（长度取 `dispatch_args[3]`）。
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

// push 布局与 `ash_render_features::gi::passes::world_filter::pack_spatial_filter_push` 一一对应。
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

// 确定性对称 8 邻切平面单位方向核（前 4 正交 + 后 4 归一化对角）：
// 步进距离真实乘 `clamp(push.radius_cells, 0, 2.5)`，8 邻总权重 2.0（4×0.30 + 4×0.20）使中心占比 ≥ 33%。
const INV_SQRT2: f32 = 0.70710678;
const SYM_OFFSETS = array<vec2f, 8>(
    vec2f(1.0, 0.0),
    vec2f(-1.0, 0.0),
    vec2f(0.0, 1.0),
    vec2f(0.0, -1.0),
    vec2f(INV_SQRT2, INV_SQRT2),
    vec2f(-INV_SQRT2, INV_SQRT2),
    vec2f(INV_SQRT2, -INV_SQRT2),
    vec2f(-INV_SQRT2, -INV_SQRT2),
);
const SYM_WEIGHTS = array<f32, 8>(
    0.30, 0.30, 0.30, 0.30,
    0.20, 0.20, 0.20, 0.20,
);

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

// 几何感知对称 8 邻切平面滤波：沿切平面按 `voxel * clamp(radius_cells, 0, 2.5)` 等距搜索 8 邻，
// 越出本级外球时回退查询 `cascade + 1`，缓曲面同桶未命中补一次切向微偏跨桶试探；
// 固定中心权 `self_weight = 1.0`（8 邻上限和 2.0 → 中心 ≥ 33%）防过糊，并用细级联平面距离防穿薄墙。
fn spatial_filter(
    slot: u32,
    cell: u32,
    source: PatchIrradiance,
    self_stats: PatchStatistics,
) -> PatchIrradiance {
    let geometry = patch_geometry[slot];
    let normal_raw = geometry.normal.xyz;
    let len_normal = length(normal_raw);
    if (len_normal <= 0.0) {
        return source;
    }
    let normal = normal_raw / len_normal;
    let position = geometry.position.xyz;
    let res = u32(gi.volume.y);
    let cascades = u32(gi.volume.z);
    let cascade = cell_cascade(cell, res);
    let voxel = voxel_size(gi.volume.x, cascade);
    let radius_cells = clamp(push.radius_cells, 0.0, 2.5);
    if (radius_cells <= 0.0) {
        return source;
    }
    let step_world = voxel * radius_cells;
    let basis = gi_tangent_basis(normal);
    let max_plane_dist = voxel * 0.30;
    let inv_plane_sigma = 1.0 / max(voxel * 0.14, 1e-3);
    let conf_denom = max(f32(gi.frame.w) * 0.25, 1.0);
    let bucket = direction_to_bucket_index(normal, BUCKET_RESOLUTION);
    let res_i = i32(res);

    let self_weight = 1.0;
    var acc_l0 = source.l0.xyz * self_weight;
    var acc_l1x = source.l1x.xyz * self_weight;
    var acc_l1y = source.l1y.xyz * self_weight;
    var acc_l1z = source.l1z.xyz * self_weight;
    var weight_sum = self_weight;

    let taps = clamp(push.taps, 1u, 8u);
    for (var i = 0u; i < taps; i = i + 1u) {
        let dir2 = SYM_OFFSETS[i];
        let offset = basis * vec3f(dir2.x, dir2.y, 0.0);
        let tap_position = position + offset * step_world;
        var tap_cascade = cascade;
        var tap_voxel = voxel;
        if (!is_inside_cascade(gi.target_pos.xyz, tap_position, voxel, res)) {
            if (cascade + 1u < cascades
                && is_inside_cascade(gi.target_pos.xyz, tap_position, voxel * 2.0, res))
            {
                tap_cascade = cascade + 1u;
                tap_voxel = voxel * 2.0;
            } else {
                continue;
            }
        }
        let tap_offset = gi.cascade_offsets[tap_cascade].xyz;
        let p_warped = voxel_warp_position(tap_position, tap_voxel);
        let pv = volume_position(p_warped, tap_voxel, tap_offset, res_i);
        let storage = volume_to_storage(pv, tap_offset, res_i);
        let tap_cell = cell_index(tap_cascade, storage, bucket, res);
        var neighbor_slot = cell_patch[tap_cell];
        // 缓曲面跨越八面体方向桶边界时，沿步进方向微偏法线（~14°）补做一次跨桶试探。
        if (neighbor_slot == INVALID_PATCH || neighbor_slot == slot) {
            let alt_n = normalize(normal + offset * 0.25);
            let alt_bucket = direction_to_bucket_index(alt_n, BUCKET_RESOLUTION);
            if (alt_bucket != bucket) {
                let alt_cell = cell_index(tap_cascade, storage, alt_bucket, res);
                neighbor_slot = cell_patch[alt_cell];
            }
        }
        if (neighbor_slot == INVALID_PATCH || neighbor_slot == slot) {
            continue;
        }
        let n_stats = patch_statistics[neighbor_slot];
        if (!neighbor_usable(n_stats)) {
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
        if (n_dot < 0.85) {
            continue;
        }
        let delta = n_geo.position.xyz - position;
        let plane_dist = max(abs(dot(delta, normal)), abs(dot(delta, n_normal)));
        if (plane_dist > max_plane_dist) {
            continue;
        }
        let w_spatial = SYM_WEIGHTS[i];
        let w_plane = exp(-plane_dist * inv_plane_sigma);
        let nd2 = n_dot * n_dot;
        let nd4 = nd2 * nd2;
        let w_normal = nd4 * nd4;
        let n_conf = clamp(f32(n_stats.update_count) / conf_denom, 0.15, 1.0);
        let n_var = (n_stats.variance.x + n_stats.variance.y + n_stats.variance.z) * (1.0 / 3.0);
        let w_var = 1.0 / (1.0 + clamp(n_var, 0.0, 16.0) * 0.5);
        let weight = w_spatial * w_plane * w_normal * n_conf * w_var;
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
        out = spatial_filter(slot, cell, source, statistics);
    }
    filtered_irradiance0[slot] = out;
}
