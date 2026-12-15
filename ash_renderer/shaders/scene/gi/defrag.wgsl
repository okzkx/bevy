// 表面缓存池整理（compute）：压缩 ring 区间空洞，Phase 2 彻底清零本波旧槽 `patch_cell[src]`
// 消除僵尸槽残留，翻页时同步更新 `dispatch_args[4]` 供下帧 `eviction` Indirect Dispatch。
// #import gi_cell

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

@compute @workgroup_size(256)
fn cs_main(@builtin(local_invocation_index) lid: u32) {
    let capacity = u32(gi.volume.w);
    let flip = atomicLoad(&ring[0]);
    let read_config = 4u + flip * 4u;
    let write_config = 4u + (1u - flip) * 4u;
    let start = atomicLoad(&ring[read_config]);
    let count = atomicLoad(&ring[read_config + 1u]);
    let scan = atomicLoad(&ring[read_config + 2u]);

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

    workgroupBarrier();
    storageBarrier();

    // —— Phase 2（清源相位）：所有已读取源槽统一清为 INVALID，保证搬空后零僵尸槽 ——
    // 安全性：本波源区间 [scan, scan+512) 与前序波写区间 [0, write_count_prev) 严格不相交。
    if (slot0 != INVALID_PATCH) {
        patch_cell[slot0] = INVALID_PATCH;
    }
    if (slot1 != INVALID_PATCH) {
        patch_cell[slot1] = INVALID_PATCH;
    }

    workgroupBarrier();
    storageBarrier();

    // —— Phase 3（写相位）：原子取号紧致回写，仅在 dst != src 时搬移重数据 ——
    if (live0 == 1u) {
        let dst_offset = atomicAdd(&ring[write_config + 1u], 1u);
        let dst = (start + dst_offset) % capacity;
        patch_cell[dst] = cell0;
        if (dst != slot0) {
            patch_geometry[dst] = geometry0;
            patch_irradiance0[dst] = irradiance0_a;
            patch_irradiance1[dst] = irradiance1_a;
            patch_statistics[dst] = statistics0;
            cell_patch[cell0] = dst;
            filtered_irradiance0[dst] = filtered0_a;
            filtered_irradiance1[dst] = filtered1_a;
            atomicAdd(&counters[3], 1u);
        }
    }
    if (live1 == 1u) {
        let dst_offset = atomicAdd(&ring[write_config + 1u], 1u);
        let dst = (start + dst_offset) % capacity;
        patch_cell[dst] = cell1;
        if (dst != slot1) {
            patch_geometry[dst] = geometry1;
            patch_irradiance0[dst] = irradiance0_b;
            patch_irradiance1[dst] = irradiance1_b;
            patch_statistics[dst] = statistics1;
            cell_patch[cell1] = dst;
            filtered_irradiance0[dst] = filtered0_b;
            filtered_irradiance1[dst] = filtered1_b;
            atomicAdd(&counters[3], 1u);
        }
    }

    workgroupBarrier();
    storageBarrier();

    // —— 游标推进；扫完区间翻转读/写配置并更新 eviction indirect 组数 ——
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
            atomicStore(&dispatch_args[4], (compacted + 63u) / 64u);
        }
    }
}
