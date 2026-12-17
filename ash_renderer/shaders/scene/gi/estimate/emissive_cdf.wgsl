// 自发光三角形功率两级并行前缀和 CDF 构建（compute，仅在场景/材质/变换脏帧紧接 emissive_build 执行）：
// 1. `cs_block_scan`（4 组 × 64 线程 = 256 线程，每线程 Kahan 累加一块 512 条）：
//    写入块内包含前缀和到 `emissive_cdf[start..end)`，并将块总功率写入块和区；
// 2. `cs_scan_blocks`（1 组 × 1 线程）：扫描 256 个块总和转为独占块偏移，并写总功率到末尾槽；
// 3. `cs_add_blocks`（256 组 × 256 线程）：为第 1..255 块并行回加独占块偏移，产出全局单调包含前缀和，
//    并将末元素同步写回末尾总功率槽，确保 `total_flux == cdf[count - 1]` 逐位一致。
// #import gi/emissive

@group(0) @binding(12) var<storage, read> emissive_triangles: array<EmissiveTriangle>;
@group(0) @binding(19) var<storage, read> dispatch_args: array<u32, 16>;
@group(0) @binding(20) var<storage, read_write> emissive_cdf: array<f32>;

// 非有限数或非正值归零，防止单条坏数据污染整张前缀和表。
fn sanitize_flux(x: f32) -> f32 {
    if (!(x > 0.0) || !(x < 1e30)) {
        return 0.0;
    }
    return x;
}

@compute @workgroup_size(64)
fn cs_block_scan(@builtin(global_invocation_id) gid: vec3u) {
    let block = gid.x;
    if (block >= GI_EMISSIVE_CDF_BLOCK_COUNT) {
        return;
    }
    let count = min(dispatch_args[12], GI_EMISSIVE_CAPACITY);
    let start = block * GI_EMISSIVE_CDF_BLOCK_ELEMS;
    if (start >= count) {
        emissive_cdf[GI_EMISSIVE_CDF_BLOCK_OFFSET + block] = 0.0;
        return;
    }
    let end = min(start + GI_EMISSIVE_CDF_BLOCK_ELEMS, count);
    var acc = 0.0;
    var comp = 0.0;
    for (var i = start; i < end; i = i + 1u) {
        let s = sanitize_flux(emissive_triangles[i].emissive.w);
        let y = s - comp;
        let t = acc + y;
        comp = (t - acc) - y;
        acc = max(t, acc);
        emissive_cdf[i] = acc;
    }
    emissive_cdf[GI_EMISSIVE_CDF_BLOCK_OFFSET + block] = acc;
}

@compute @workgroup_size(1)
fn cs_scan_blocks() {
    let count = min(dispatch_args[12], GI_EMISSIVE_CAPACITY);
    var acc = 0.0;
    var comp = 0.0;
    for (var b = 0u; b < GI_EMISSIVE_CDF_BLOCK_COUNT; b = b + 1u) {
        let idx = GI_EMISSIVE_CDF_BLOCK_OFFSET + b;
        let s = sanitize_flux(emissive_cdf[idx]);
        emissive_cdf[idx] = acc;
        let y = s - comp;
        let t = acc + y;
        comp = (t - acc) - y;
        acc = max(t, acc);
    }
    emissive_cdf[GI_EMISSIVE_CDF_TOTAL_INDEX] = select(0.0, acc, count > 0u);
}

@compute @workgroup_size(256)
fn cs_add_blocks(
    @builtin(workgroup_id) wid: vec3u,
    @builtin(local_invocation_id) lid: vec3u,
) {
    let count = min(dispatch_args[12], GI_EMISSIVE_CAPACITY);
    let block_start = wid.x * GI_EMISSIVE_CDF_BLOCK_ELEMS;
    if (wid.x == 0u || block_start >= count) {
        return;
    }
    let block_offset = emissive_cdf[GI_EMISSIVE_CDF_BLOCK_OFFSET + wid.x];
    let last = count - 1u;
    let i0 = block_start + lid.x;
    let i1 = block_start + lid.x + 256u;
    if (i0 < count) {
        let v = emissive_cdf[i0] + block_offset;
        emissive_cdf[i0] = v;
        if (i0 == last) {
            emissive_cdf[GI_EMISSIVE_CDF_TOTAL_INDEX] = v;
        }
    }
    if (i1 < count) {
        let v = emissive_cdf[i1] + block_offset;
        emissive_cdf[i1] = v;
        if (i1 == last) {
            emissive_cdf[GI_EMISSIVE_CDF_TOTAL_INDEX] = v;
        }
    }
}
