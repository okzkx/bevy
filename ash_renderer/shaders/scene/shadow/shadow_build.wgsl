// 阴影独立单趟剔除与间接命令组装（shadow_cull_build）：
// 仅针对 push.dirty_mask 指定的脏级联，一趟完成：
// ① 世界保守包围盒推导 → ② 级联六平面剔除 → ③ 远级联亚 texel 小投射体剔除 →
// ④ 独立光空间阴影 LOD 选档 → ⑤ 原子压缩写入单面不透明 / 双面不透明 / MASK 命令环与诊断标记。
// #import core/lod_pick
// #import lighting/shadow_ubo

@group(0) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(0) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(0) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(0) @binding(4) var<storage, read> presence: array<u32>;
@group(0) @binding(7) var<storage, read> lod_table: array<LodEntry>;
@group(0) @binding(8) var<storage, read> lod_levels: array<u32>;

@group(1) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(1) @binding(5) var<storage, read_write> shadow_marks: array<u32>;
@group(1) @binding(6) var<storage, read_write> commands_c0: array<IndirectCommand>;
@group(1) @binding(7) var<storage, read_write> commands_c1: array<IndirectCommand>;
@group(1) @binding(8) var<storage, read_write> commands_c2: array<IndirectCommand>;
@group(1) @binding(9) var<storage, read_write> commands_c3: array<IndirectCommand>;
@group(1) @binding(10) var<storage, read_write> mask_commands_c0: array<IndirectCommand>;
@group(1) @binding(11) var<storage, read_write> mask_commands_c1: array<IndirectCommand>;
@group(1) @binding(12) var<storage, read_write> mask_commands_c2: array<IndirectCommand>;
// 12×u32：0..4 单面/主不透明 c0..3、4..8 双面不透明 c0..3、8..11 MASK c0..2、11 预留。
@group(1) @binding(13) var<storage, read_write> counts: array<atomic<u32>, 12>;
@group(1) @binding(14) var<storage, read_write> double_sided_commands_c0: array<IndirectCommand>;
@group(1) @binding(15) var<storage, read_write> double_sided_commands_c1: array<IndirectCommand>;
@group(1) @binding(16) var<storage, read_write> double_sided_commands_c2: array<IndirectCommand>;
@group(1) @binding(17) var<storage, read_write> double_sided_commands_c3: array<IndirectCommand>;

var<immediate> push: PushShadowBuild;
struct PushShadowBuild {
    count: u32,
    compact: u32,
    dirty_mask: u32,
    mask_cascades: u32,
    min_caster_texels: f32,
    backface_culling: u32,
}

fn aabb_outside(pl: vec4f, wmin: vec3f, wmax: vec3f) -> bool {
    let px = select(wmin.x, wmax.x, pl.x >= 0.0);
    let py = select(wmin.y, wmax.y, pl.y >= 0.0);
    let pz = select(wmin.z, wmax.z, pl.z >= 0.0);
    return pl.x * px + pl.y * py + pl.z * pz + pl.w < 0.0;
}

fn cascade_visible(c: u32, wmin: vec3f, wmax: vec3f, diag: f32) -> u32 {
    for (var p = 0u; p < 6u; p = p + 1u) {
        if aabb_outside(shadow.planes[c * 6u + p], wmin, wmax) {
            return 0u;
        }
    }
    // 远级联（c >= 1）分级亚 texel 小投射体剔除：越远级联越过滤无法形成可见投影的碎小物
    if c >= 1u && push.min_caster_texels > 0.0 {
        let tier_scale = select(select(1.0, 2.5, c == 2u), 5.0, c == 3u);
        if diag < push.min_caster_texels * tier_scale * shadow.texel_world[c] {
            return 0u;
        }
    }
    return 1u;
}

fn build_cmd(rec: ObjectRecord, slot: u32, target_lod: u32) -> IndirectCommand {
    let pins = pick_lod_entry(rec, slot, min(target_lod, MAX_LOD_LEVELS - 1u));
    return IndirectCommand(
        pins.index_count,
        0u,
        pins.first_index,
        bitcast<i32>(pins.vertex_base),
        slot,
    );
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if i >= push.count {
        return;
    }
    let slot = presence[i];
    let rec = objects[slot];
    let model = models[slot];
    var wmin = vec3f(1e30);
    var wmax = vec3f(-1e30);
    for (var k = 0u; k < 8u; k = k + 1u) {
        let p = (model * vec4f(aabb_corner(rec, k), 1.0)).xyz;
        wmin = min(wmin, p);
        wmax = max(wmax, p);
    }
    let diag = length(wmax - wmin);

    let mat = materials[rec.material_index];
    let is_transparent = material_is_transparent(mat);
    let is_mask = mat.alpha_mode == ALPHA_MODE_MASK;
    let is_double_sided = (mat.flags & MATERIAL_FLAG_DOUBLE_SIDED) != 0u;
    // 关闭硬件背面剔除时主不透明通道已走 depth_cull_none，无需再分流至双面命令环。
    let split_double_sided = push.backface_culling != 0u && is_double_sided;
    let main_lod = min(lod_levels[slot], MAX_LOD_LEVELS - 1u);
    let mask_cap = arrayLength(&mask_commands_c0);
    let ds_cap = arrayLength(&double_sided_commands_c0);

    // ---- Cascade 0 ----
    if (push.dirty_mask & 1u) != 0u {
        let vis = cascade_visible(0u, wmin, wmax, diag);
        shadow_marks[slot * 4u + 0u] = vis;
        var cmd = build_cmd(rec, slot, min(main_lod + 1u, MAX_LOD_LEVELS - 1u));
        let base = select(1u, 0u, is_transparent || cmd.index_count == 0u);
        let use_mask = is_mask && push.mask_cascades > 0u;
        let use_ds = !use_mask && split_double_sided;
        let ob = select(base, 0u, use_mask || use_ds);
        let dsb = select(0u, base, use_ds);
        let mb = select(0u, base, use_mask);
        if push.compact == 0u {
            cmd.instance_count = ob * vis;
            commands_c0[i] = cmd;
            if push.backface_culling != 0u && i < ds_cap {
                cmd.instance_count = dsb * vis;
                double_sided_commands_c0[i] = cmd;
            }
            if i < mask_cap {
                cmd.instance_count = mb * vis;
                mask_commands_c0[i] = cmd;
            }
        } else if vis != 0u {
            if ob > 0u {
                cmd.instance_count = ob;
                commands_c0[atomicAdd(&counts[0], 1u)] = cmd;
            } else if dsb > 0u {
                let idx = atomicAdd(&counts[4], 1u);
                if idx < ds_cap {
                    cmd.instance_count = dsb;
                    double_sided_commands_c0[idx] = cmd;
                }
            } else if mb > 0u {
                let idx = atomicAdd(&counts[8], 1u);
                if idx < mask_cap {
                    cmd.instance_count = mb;
                    mask_commands_c0[idx] = cmd;
                }
            }
        }
    }

    // ---- Cascade 1 ----
    if (push.dirty_mask & 2u) != 0u {
        let vis = cascade_visible(1u, wmin, wmax, diag);
        shadow_marks[slot * 4u + 1u] = vis;
        var cmd = build_cmd(rec, slot, max(main_lod + 1u, 1u));
        let base = select(1u, 0u, is_transparent || cmd.index_count == 0u);
        let use_mask = is_mask && push.mask_cascades > 1u;
        let use_ds = !use_mask && split_double_sided;
        let ob = select(base, 0u, use_mask || use_ds);
        let dsb = select(0u, base, use_ds);
        let mb = select(0u, base, use_mask);
        if push.compact == 0u {
            cmd.instance_count = ob * vis;
            commands_c1[i] = cmd;
            if push.backface_culling != 0u && i < ds_cap {
                cmd.instance_count = dsb * vis;
                double_sided_commands_c1[i] = cmd;
            }
            if i < mask_cap {
                cmd.instance_count = mb * vis;
                mask_commands_c1[i] = cmd;
            }
        } else if vis != 0u {
            if ob > 0u {
                cmd.instance_count = ob;
                commands_c1[atomicAdd(&counts[1], 1u)] = cmd;
            } else if dsb > 0u {
                let idx = atomicAdd(&counts[5], 1u);
                if idx < ds_cap {
                    cmd.instance_count = dsb;
                    double_sided_commands_c1[idx] = cmd;
                }
            } else if mb > 0u {
                let idx = atomicAdd(&counts[9], 1u);
                if idx < mask_cap {
                    cmd.instance_count = mb;
                    mask_commands_c1[idx] = cmd;
                }
            }
        }
    }

    // ---- Cascade 2 ----
    if (push.dirty_mask & 4u) != 0u {
        let vis = cascade_visible(2u, wmin, wmax, diag);
        shadow_marks[slot * 4u + 2u] = vis;
        var cmd = build_cmd(rec, slot, max(main_lod + 1u, 2u));
        let base = select(1u, 0u, is_transparent || cmd.index_count == 0u);
        let use_mask = is_mask && push.mask_cascades > 2u;
        let use_ds = !use_mask && split_double_sided;
        let ob = select(base, 0u, use_mask || use_ds);
        let dsb = select(0u, base, use_ds);
        let mb = select(0u, base, use_mask);
        if push.compact == 0u {
            cmd.instance_count = ob * vis;
            commands_c2[i] = cmd;
            if push.backface_culling != 0u && i < ds_cap {
                cmd.instance_count = dsb * vis;
                double_sided_commands_c2[i] = cmd;
            }
            if i < mask_cap {
                cmd.instance_count = mb * vis;
                mask_commands_c2[i] = cmd;
            }
        } else if vis != 0u {
            if ob > 0u {
                cmd.instance_count = ob;
                commands_c2[atomicAdd(&counts[2], 1u)] = cmd;
            } else if dsb > 0u {
                let idx = atomicAdd(&counts[6], 1u);
                if idx < ds_cap {
                    cmd.instance_count = dsb;
                    double_sided_commands_c2[idx] = cmd;
                }
            } else if mb > 0u {
                let idx = atomicAdd(&counts[10], 1u);
                if idx < mask_cap {
                    cmd.instance_count = mb;
                    mask_commands_c2[idx] = cmd;
                }
            }
        }
    }

    // ---- Cascade 3（恒不透明实心，不走 MASK；双面仍分流无背面剔除，防远级联穿墙漏光）----
    if (push.dirty_mask & 8u) != 0u {
        let vis = cascade_visible(3u, wmin, wmax, diag);
        shadow_marks[slot * 4u + 3u] = vis;
        var cmd = build_cmd(rec, slot, MAX_LOD_LEVELS - 1u);
        let base = select(1u, 0u, is_transparent || cmd.index_count == 0u);
        let ob = select(base, 0u, split_double_sided);
        let dsb = select(0u, base, split_double_sided);
        if push.compact == 0u {
            cmd.instance_count = ob * vis;
            commands_c3[i] = cmd;
            if push.backface_culling != 0u && i < ds_cap {
                cmd.instance_count = dsb * vis;
                double_sided_commands_c3[i] = cmd;
            }
        } else if vis != 0u {
            if ob > 0u {
                cmd.instance_count = ob;
                commands_c3[atomicAdd(&counts[3], 1u)] = cmd;
            } else if dsb > 0u {
                let idx = atomicAdd(&counts[7], 1u);
                if idx < ds_cap {
                    cmd.instance_count = dsb;
                    double_sided_commands_c3[idx] = cmd;
                }
            }
        }
    }
}
