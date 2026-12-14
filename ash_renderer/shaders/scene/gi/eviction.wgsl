// 9.5 心跳淘汰（compute）：容量线程（不是活跃数——线程里先判槽是否在用）。心跳距离按
// 模 65536 的最短距算（直接相减会在约 18 分钟处把全场同时淘汰）。
//
// multi-bounce 开启时，过期的 rank 0 先降到 rank 1，再给一个回收周期。
// 陈旧槽指针（整理搬走后残留的 patch→cell）只清自己，不碰已指向新槽的 cell。
//
// 接口：set0 b0 cell→patch / b5 统计（心跳） / b6 patch→cell / b7 ring / b8 计数 / b9 UBO。
// dispatch 线程 = 池容量。
// #import gi_cell

@group(0) @binding(0) var<storage, read_write> cell_patch: array<u32>;
@group(0) @binding(5) var<storage, read_write> patch_statistics: array<PatchStatistics>;
@group(0) @binding(6) var<storage, read_write> patch_cell: array<u32>;
@group(0) @binding(7) var<storage, read_write> ring: array<atomic<u32>, 12>;
@group(0) @binding(8) var<storage, read_write> counters: array<atomic<u32>, 24>;
@group(0) @binding(9) var<uniform> gi: GiUniforms;

var<workgroup> wg_active: atomic<u32>;
var<workgroup> wg_converged: atomic<u32>;
var<workgroup> wg_estimated: atomic<u32>;
var<workgroup> wg_variance_q10: atomic<u32>;

@compute @workgroup_size(64)
fn cs_main(
    @builtin(global_invocation_id) gid: vec3u,
    @builtin(local_invocation_id) lid: vec3u,
) {
    if (lid.x == 0u) {
        atomicStore(&wg_active, 0u);
        atomicStore(&wg_converged, 0u);
        atomicStore(&wg_estimated, 0u);
        atomicStore(&wg_variance_q10, 0u);
    }
    workgroupBarrier();

    let slot = gid.x;
    var alive = false;
    if (slot < u32(gi.volume.w)) {
        let cell = patch_cell[slot];
        if (cell != INVALID_PATCH) {
            // 陈旧指针（整理把它搬走了）：只清自己，别误清 cell 现在指向的活 patch。
            if (cell_patch[cell] != slot) {
                patch_cell[slot] = INVALID_PATCH;
            } else {
                let age = heartbeat_age(gi.frame.x, patch_statistics[slot].heartbeat);
                if (age <= gi.frame.y) {
                    alive = true;
                } else {
                    var demoted = false;
                    // 只有过期的可见 patch 才降为 bounce；近期 rank 0 跨播种相位保持有效。
                    if (gi.frame.z != 0u) {
                        let rank = patch_statistics[slot].state & 0xFFu;
                        if (rank == 0u) {
                            patch_statistics[slot].state =
                                (patch_statistics[slot].state & ~0xFFu) | 1u;
                            patch_statistics[slot].heartbeat = gi.frame.x & 0xFFFFu;
                            demoted = true;
                            alive = true;
                        }
                    }
                    if (!demoted) {
                        patch_cell[slot] = INVALID_PATCH;
                        cell_patch[cell] = INVALID_PATCH;
                        atomicSub(&ring[1], 1u);
                        atomicAdd(&counters[2], 1u);
                    }
                }
            }
        }
    }

    if (alive) {
        let stats = patch_statistics[slot];
        atomicAdd(&wg_active, 1u);
        if (stats.update_count >= gi.frame.w) {
            atomicAdd(&wg_converged, 1u);
        }
        if (stats.update_count > 0u) {
            atomicAdd(&wg_estimated, 1u);
            let v_mean = (stats.variance.x + stats.variance.y + stats.variance.z) * (1.0 / 3.0);
            let q = u32(clamp(v_mean, 0.0, 64.0) * 1024.0 + 0.5);
            atomicAdd(&wg_variance_q10, q);
        }
    }
    workgroupBarrier();

    if (lid.x == 0u) {
        let a = atomicLoad(&wg_active);
        if (a > 0u) {
            atomicAdd(&counters[16], a);
        }
        let c = atomicLoad(&wg_converged);
        if (c > 0u) {
            atomicAdd(&counters[17], c);
        }
        let e = atomicLoad(&wg_estimated);
        if (e > 0u) {
            atomicAdd(&counters[18], e);
        }
        let vq = atomicLoad(&wg_variance_q10);
        if (vq > 0u) {
            atomicAdd(&counters[19], vq);
        }
    }
}
