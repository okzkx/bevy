// 表面缓存池保序整理（compute）：使用 256 元 workgroup Blelloch 独占前缀和替代并发原子抢号，
// 零空洞区零字节搬移且全程严格保序；翻页后于 ring[3] 落帧标使同帧剩余波次立即早退，
// 同步更新 `dispatch_args[4]` 供下帧 `eviction` Indirect Dispatch。
// #import gi/cell

const DEFRAG_WAVE: u32 = 512u;

@group(0) @binding(0) var<storage, read_write> cell_patch: array<u32>;
@group(0) @binding(2) var<storage, read_write> patch_geometry: array<PatchGeometry>;
@group(0) @binding(3) var<storage, read_write> patch_irradiance0: array<PatchIrradiance>;
@group(0) @binding(4) var<storage, read_write> patch_irradiance1: array<PatchIrradiance>;
@group(0) @binding(5) var<storage, read_write> patch_statistics: array<PatchStatistics>;
@group(0) @binding(6) var<storage, read_write> patch_cell: array<u32>;
@group(0) @binding(7) var<storage, read_write> ring: array<atomic<u32>, 12>;
@group(0) @binding(8) var<storage, read_write> counters: array<atomic<u32>, 24>;
@group(0) @binding(9) var<uniform> gi: GiUniforms;
@group(0) @binding(14) var<storage, read_write> filtered_irradiance0: array<PatchIrradiance>;
@group(0) @binding(15) var<storage, read_write> filtered_irradiance1: array<PatchIrradiance>;
@group(0) @binding(19) var<storage, read_write> dispatch_args: array<atomic<u32>, 16>;

var<workgroup> wg_scan: array<u32, 256>;
var<workgroup> wg_wave_base: u32;
var<workgroup> wg_wave_live: u32;

@compute @workgroup_size(256)
fn cs_main(@builtin(local_invocation_index) lid: u32) {
    let capacity = u32(gi.volume.w);
    if (capacity == 0u) {
        return;
    }
    // 同帧前序波已完成翻页时剩余波直接早退，杜绝同帧重扫已压紧区间。
    let flip_epoch = (gi.frame.x & 0x7FFFFFFFu) | 0x80000000u;
    if (atomicLoad(&ring[3]) == flip_epoch) {
        return;
    }
    let flip = atomicLoad(&ring[0]);
    let read_config = 4u + flip * 4u;
    let write_config = 4u + (1u - flip) * 4u;
    let start = atomicLoad(&ring[read_config]);
    let count = min(atomicLoad(&ring[read_config + 1u]), capacity);
    let scan = atomicLoad(&ring[read_config + 2u]);
    if (count == 0u || scan >= count) {
        return;
    }
    let wave_len = min(count - scan, DEFRAG_WAVE);

    // —— Phase 1（读相位）：本波两条源记录完整读入私有寄存器 ——
    let offset0 = scan + lid * 2u;
    let offset1 = offset0 + 1u;
    var cell0 = INVALID_PATCH;
    var cell1 = INVALID_PATCH;
    var live0 = 0u;
    var live1 = 0u;
    var geometry0: PatchGeometry;
    var geometry1: PatchGeometry;
    var irradiance0_a: PatchIrradiance;
    var irradiance1_a: PatchIrradiance;
    var irradiance0_b: PatchIrradiance;
    var irradiance1_b: PatchIrradiance;
    var statistics0: PatchStatistics;
    var statistics1: PatchStatistics;
    var filtered0_a: PatchIrradiance;
    var filtered1_a: PatchIrradiance;
    var filtered0_b: PatchIrradiance;
    var filtered1_b: PatchIrradiance;
    var slot0 = INVALID_PATCH;
    var slot1 = INVALID_PATCH;

    if (offset0 < count) {
        let slot = (start + offset0) % capacity;
        slot0 = slot;
        let cell = patch_cell[slot];
        if (cell != INVALID_PATCH && cell_patch[cell] == slot) {
            live0 = 1u;
            cell0 = cell;
            geometry0 = patch_geometry[slot];
            irradiance0_a = patch_irradiance0[slot];
            irradiance1_a = patch_irradiance1[slot];
            statistics0 = patch_statistics[slot];
            filtered0_a = filtered_irradiance0[slot];
            filtered1_a = filtered_irradiance1[slot];
        }
    }
    if (offset1 < count) {
        let slot = (start + offset1) % capacity;
        slot1 = slot;
        let cell = patch_cell[slot];
        if (cell != INVALID_PATCH && cell_patch[cell] == slot) {
            live1 = 1u;
            cell1 = cell;
            geometry1 = patch_geometry[slot];
            irradiance0_b = patch_irradiance0[slot];
            irradiance1_b = patch_irradiance1[slot];
            statistics1 = patch_statistics[slot];
            filtered0_b = filtered_irradiance0[slot];
            filtered1_b = filtered_irradiance1[slot];
        }
    }

    // —— Phase 1.5（256 元 Blelloch 独占前缀和）：计算严格保序目标偏移 ——
    wg_scan[lid] = live0 + live1;
    for (var stride = 1u; stride < 256u; stride = stride << 1u) {
        workgroupBarrier();
        let idx = (lid + 1u) * (stride << 1u) - 1u;
        if (idx < 256u) {
            wg_scan[idx] = wg_scan[idx] + wg_scan[idx - stride];
        }
    }
    workgroupBarrier();
    if (lid == 0u) {
        let total_live = wg_scan[255u];
        wg_wave_live = total_live;
        wg_wave_base = atomicAdd(&ring[write_config + 1u], total_live);
        wg_scan[255u] = 0u;
    }
    for (var stride = 128u; stride >= 1u; stride = stride >> 1u) {
        workgroupBarrier();
        let idx = (lid + 1u) * (stride << 1u) - 1u;
        if (idx < 256u) {
            let t = wg_scan[idx - stride];
            wg_scan[idx - stride] = wg_scan[idx];
            wg_scan[idx] = wg_scan[idx] + t;
        }
    }
    workgroupBarrier();
    storageBarrier();

    // 零空洞快路径：前序区间与本波均无空洞时每个槽原地不动（dst == src），跳过全部写回实现零字节搬移。
    let no_moves = wg_wave_base == scan && wg_wave_live == wave_len;
    if (!no_moves) {
        // —— Phase 2（清源相位）：清本波旧槽消除搬空后的僵尸槽残留 ——
        if (slot0 != INVALID_PATCH) {
            patch_cell[slot0] = INVALID_PATCH;
        }
        if (slot1 != INVALID_PATCH) {
            patch_cell[slot1] = INVALID_PATCH;
        }

        workgroupBarrier();
        storageBarrier();

        // —— Phase 3（保序写相位）：按前缀和确定性落槽，仅在 dst != src 时搬移重数据 ——
        let base_offset = wg_wave_base + wg_scan[lid];
        var moved = 0u;
        if (live0 == 1u) {
            let dst = (start + base_offset) % capacity;
            patch_cell[dst] = cell0;
            if (dst != slot0) {
                patch_geometry[dst] = geometry0;
                patch_irradiance0[dst] = irradiance0_a;
                patch_irradiance1[dst] = irradiance1_a;
                patch_statistics[dst] = statistics0;
                cell_patch[cell0] = dst;
                filtered_irradiance0[dst] = filtered0_a;
                filtered_irradiance1[dst] = filtered1_a;
                moved = moved + 1u;
            }
        }
        if (live1 == 1u) {
            let dst = (start + base_offset + live0) % capacity;
            patch_cell[dst] = cell1;
            if (dst != slot1) {
                patch_geometry[dst] = geometry1;
                patch_irradiance0[dst] = irradiance0_b;
                patch_irradiance1[dst] = irradiance1_b;
                patch_statistics[dst] = statistics1;
                cell_patch[cell1] = dst;
                filtered_irradiance0[dst] = filtered0_b;
                filtered_irradiance1[dst] = filtered1_b;
                moved = moved + 1u;
            }
        }
        if (moved > 0u) {
            atomicAdd(&counters[3], moved);
        }
    }

    workgroupBarrier();
    storageBarrier();

    // —— 游标推进；扫完区间翻转读/写配置、记同帧翻页戳并更新 eviction indirect 组数 ——
    if (lid == 0u) {
        let new_scan = min(scan + DEFRAG_WAVE, count);
        atomicStore(&ring[read_config + 2u], new_scan);
        if (new_scan >= count) {
            let compacted = atomicLoad(&ring[write_config + 1u]);
            atomicStore(&ring[write_config], start);
            atomicStore(&ring[write_config + 2u], 0u);
            atomicStore(&ring[read_config + 1u], 0u);
            atomicStore(&ring[read_config + 2u], 0u);
            atomicStore(&ring[0], 1u - flip);
            atomicStore(&ring[3], flip_epoch);
            atomicStore(&dispatch_args[4], (compacted + 63u) / 64u);
        }
    }
}
