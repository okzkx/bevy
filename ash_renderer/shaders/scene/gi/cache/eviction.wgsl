// 心跳淘汰 + 紧凑活跃表构建（GPU-driven Indirect Dispatch，仅覆盖 ring 有效区间）：
// 1. 仅扫描 [start .. start + ring_count) 区间，消灭 65,536 满池空转；
// 2. 强制校验 cell_patch[cell] == slot 不变式并清理任何残余僵尸指针；
// 3. 存活 patch 经 workgroup 共享内存聚合压入 `active_patches[]`，写 `dispatch_args[0..4]`
//    供下游 estimation / spatial_filter / temporal_filter 走 vkCmdDispatchIndirect；
// 4. 同趟汇总全池 active / converged / estimated / variance_q10 进 `counters[16..19]`。
// #import core/color_space
// #import gi/cell

@group(0) @binding(0) var<storage, read_write> cell_patch: array<u32>;
@group(0) @binding(3) var<storage, read> patch_irradiance0: array<PatchIrradiance>;
@group(0) @binding(4) var<storage, read> patch_irradiance1: array<PatchIrradiance>;
@group(0) @binding(5) var<storage, read_write> patch_statistics: array<PatchStatistics>;
@group(0) @binding(6) var<storage, read_write> patch_cell: array<u32>;
@group(0) @binding(7) var<storage, read_write> ring: array<atomic<u32>, 12>;
@group(0) @binding(8) var<storage, read_write> counters: array<atomic<u32>, 24>;
@group(0) @binding(9) var<uniform> gi: GiUniforms;
@group(0) @binding(18) var<storage, read_write> active_patches: array<u32>;
@group(0) @binding(19) var<storage, read_write> dispatch_args: array<atomic<u32>, 16>;

var<workgroup> wg_active: atomic<u32>;
var<workgroup> wg_converged: atomic<u32>;
var<workgroup> wg_estimated: atomic<u32>;
var<workgroup> wg_variance_q10: atomic<u32>;
var<workgroup> wg_evicted: atomic<u32>;
var<workgroup> wg_list_base: u32;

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
        atomicStore(&wg_evicted, 0u);
        wg_list_base = 0u;
    }
    workgroupBarrier();

    let capacity = u32(gi.volume.w);
    let flip = atomicLoad(&ring[0]);
    let read_config = 4u + flip * 4u;
    let start = atomicLoad(&ring[read_config]);
    let count = min(atomicLoad(&ring[read_config + 1u]), capacity);

    var alive = false;
    var slot = INVALID_PATCH;
    var local_rank = 0u;
    if (gid.x < count && capacity > 0u) {
        slot = (start + gid.x) % capacity;
        let cell = patch_cell[slot];
        if (cell != INVALID_PATCH) {
            if (cell_patch[cell] != slot) {
                patch_cell[slot] = INVALID_PATCH;
            } else {
                let age = heartbeat_age(gi.frame.x, patch_statistics[slot].heartbeat);
                if (age <= gi.frame.y) {
                    alive = true;
                } else {
                    var demoted = false;
                    // 只有开启离屏 bounce 申请（gi.ring.w != 0）时才将过期可见 patch 降为 rank 1 续命。
                    if (gi.ring.w != 0u) {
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
                        atomicAdd(&wg_evicted, 1u);
                    }
                }
            }
        }
    }

    if (alive) {
        local_rank = atomicAdd(&wg_active, 1u);
        let stats = patch_statistics[slot];
        if (stats.update_count >= gi.frame.w) {
            // 校验短/长均值一致性（按短时 EMA 方差缩减比例随 rel_sigma 自适应放宽，低噪区保持 0.15 下限），
            // 既防止流送残影/跃变未稳前提前冻结，又确保稳态低样本场景正常达到收敛冻结门槛。
            let prev_irr = select(
                patch_irradiance0[slot].l0.xyz,
                patch_irradiance1[slot].l0.xyz,
                ((gi.frame.x - 1u) & 1u) == 1u,
            );
            let long_luma = luma_rec709(max(prev_irr, vec3f(0.0)));
            let short_luma = luma_rec709(max(stats.mean.xyz, vec3f(0.0)));
            let drift = abs(short_luma - long_luma) / max(max(long_luma, short_luma), 0.25);
            let short_cap = clamp(gi.estimation_f.x, 0.5, 0.99);
            let ema_sigma_scale = sqrt((1.0 - short_cap) / max(1.0 + short_cap, 1.0));
            let rel_sigma = sqrt(clamp(
                (stats.variance.x + stats.variance.y + stats.variance.z) * (1.0 / 3.0),
                0.0,
                16.0,
            ));
            let drift_limit = max(0.15, rel_sigma * ema_sigma_scale * 2.5);
            if (drift <= drift_limit) {
                atomicAdd(&wg_converged, 1u);
            }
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
            let base = atomicAdd(&dispatch_args[3], a);
            wg_list_base = base;
            let total = min(base + a, capacity);
            atomicMax(&dispatch_args[0], (total + 63u) / 64u);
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
        let ev = atomicLoad(&wg_evicted);
        if (ev > 0u) {
            atomicSub(&ring[1], ev);
            atomicAdd(&counters[2], ev);
        }
    }
    workgroupBarrier();

    if (alive) {
        let dst = wg_list_base + local_rank;
        if (dst < capacity) {
            active_patches[dst] = slot;
        }
    }
}
