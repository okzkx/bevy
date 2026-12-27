// 屏幕播种与分配（compute）：1/4 网格逐样本反投影 G-buffer 深度 → 平面法线 →
// 级联/桶/cell → 解析 patch（刷新或新分配）。只负责池槽分配与生命周期初始化。
//
// 接口：
// - set0 b0：每帧 UBO（inv_view_proj 反投影、ibl_enabled/ibl_intensity 种子）。
// - set1 b1/b3：G-buffer normal（A/B 着色法线）与深度（只 textureLoad，绝不 filter——
//   D32 线性过滤不可依赖，平均后的深度反投影是错的几何）。
// - set2 b4：GlobalProbe 16 桶（种子基线；与 patch 的 RGBL1 同格式）。
// - set3 b0..b9：cell/patch 表、ring 配置、计数、GI UBO（布局见 common/gi/cell.wgsl）。
// - set4 b8..b15, b18：上一帧 1/4 时域稳像辐照度与几何引导图（历史屏幕种子），以及本帧全分辨率 9-tap 平法线图。
// - push（var<immediate>，32B）：低/全分辨率尺寸 + 帧号 + 法线来源 + 历史有效性。
// #import core/frame
// #import gi/cell
// #import gi/compression
// #import gi/lookup
// #import gi/ring
// #import gi/sampling

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(4) var<storage, read> probe_buckets: array<vec4f, 64>;
@group(3) @binding(0) var<storage, read_write> cell_patch: array<u32>;
@group(3) @binding(1) var<storage, read_write> cell_marks: array<atomic<u32>>;
@group(3) @binding(2) var<storage, read_write> patch_geometry: array<PatchGeometry>;
@group(3) @binding(3) var<storage, read_write> patch_irradiance0: array<PatchIrradiance>;
@group(3) @binding(4) var<storage, read_write> patch_irradiance1: array<PatchIrradiance>;
@group(3) @binding(5) var<storage, read_write> patch_statistics: array<PatchStatistics>;
@group(3) @binding(6) var<storage, read_write> patch_cell: array<u32>;
@group(3) @binding(7) var<storage, read_write> ring: array<atomic<u32>, 12>;
@group(3) @binding(8) var<storage, read_write> counters: array<atomic<u32>, 24>;
@group(3) @binding(9) var<uniform> gi: GiUniforms;
@group(3) @binding(14) var<storage, read_write> filtered_irradiance0: array<PatchIrradiance>;
@group(3) @binding(15) var<storage, read_write> filtered_irradiance1: array<PatchIrradiance>;
@group(3) @binding(18) var<storage, read_write> active_patches: array<u32>;
@group(3) @binding(19) var<storage, read_write> dispatch_args: array<atomic<u32>, 16>;
// 上一帧 1/4 时域稳像辐照度（L0 + 全彩 3×RGBA8 L1）与上一帧 1/4 几何引导（FP32 世界位置+深度 / 法线）。
@group(4) @binding(8) var scgi_l0_hist: texture_2d<f32>;
@group(4) @binding(9) var scgi_l1x_hist: texture_2d<f32>;
@group(4) @binding(10) var scgi_l1y_hist: texture_2d<f32>;
@group(4) @binding(11) var scgi_l1z_hist: texture_2d<f32>;
@group(4) @binding(14) var scgi_prev_guide_pos: texture_2d<f32>;
@group(4) @binding(15) var scgi_prev_guide_norm: texture_2d<f32>;
@group(4) @binding(18) var flat_normal_tex: texture_2d<f32>;

var<immediate> push: PushAlloc;
struct PushAlloc {
    low_w: u32,
    low_h: u32,
    full_w: u32,
    full_h: u32,
    frame_index: u32,
    // 0 = 深度差分平面法线（默认）；1 = G-buffer 着色法线（A/B 对照）。
    normal_source: u32,
    // 1/4 目标里是否已有上一帧的终值（首帧/resize 后为 0，回退 IBL 种子）。
    history_valid: u32,
    pad0: u32,
}

// 新 patch 的 IBL 漫反射基线种子：统一读取与估算端同口径的 GlobalProbe 16 桶（Ramamoorthi 半球 L1），
// 消除截断球面 SH-L2 导致的 67% 能量虚高；IBL 关时返回全 0。
fn seed_irradiance(n: vec3f) -> PatchIrradiance {
    var out: PatchIrradiance;
    out.l0 = vec4f(0.0);
    out.l1x = vec4f(0.0);
    out.l1y = vec4f(0.0);
    out.l1z = vec4f(0.0);
    // ring.z 是位域：bit0 = 分配/种子总开关，bit1 = 历史屏幕辐照度种子。
    if (frame.ibl_enabled == 0u || (gi.ring.z & 1u) == 0u) {
        return out;
    }
    let intensity = frame.ibl_intensity;
    let base = direction_to_bucket_index(n, BUCKET_RESOLUTION) * 4u;
    out.l0 = probe_buckets[base] * intensity;
    out.l1x = probe_buckets[base + 1u] * intensity;
    out.l1y = probe_buckets[base + 2u] * intensity;
    out.l1z = probe_buckets[base + 3u] * intensity;
    return out;
}

// 上一帧的屏幕辐照度种子：按上一帧 view_proj 重投影至 1/4 历史目标，
// 利用 prev_guide_pos.xyz 与 prev_guide_norm 做世界空间对称切平面反遮挡检验，通过则作为新 patch 种子。
struct HistorySeed {
    irradiance: PatchIrradiance,
    sky_open: f32,
    accepted: u32,
}

fn history_seed(p: vec3f, n: vec3f, voxel: f32) -> HistorySeed {
    var out: HistorySeed;
    out.irradiance.l0 = vec4f(0.0);
    out.irradiance.l1x = vec4f(0.0);
    out.irradiance.l1y = vec4f(0.0);
    out.irradiance.l1z = vec4f(0.0);
    out.sky_open = 0.0;
    out.accepted = 0u;
    if (push.history_valid == 0u) {
        return out;
    }
    let clip = gi.prev_view_proj * vec4f(p, 1.0);
    if (clip.w <= 1e-4) {
        return out;
    }
    let ndc = clip.xyz / clip.w;
    // Vulkan 的 ndc.y 朝下、uv.y 朝下：`world_from_depth` 里是 `1 - 2 * uv.y`，这里取反。
    let uv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (uv.x < 0.0 || uv.y < 0.0 || uv.x >= 1.0 || uv.y >= 1.0 || ndc.z <= 0.0) {
        return out;
    }
    let low = vec2i(
        min(i32(uv.x * f32(push.low_w)), i32(push.low_w) - 1),
        min(i32(uv.y * f32(push.low_h)), i32(push.low_h) - 1),
    );
    let prev_guide_pos = textureLoad(scgi_prev_guide_pos, low, 0);
    if (!(prev_guide_pos.w > 0.0)) {
        return out;
    }
    let prev_norm = textureLoad(scgi_prev_guide_norm, low, 0).xyz;
    if (dot(prev_norm, n) < 0.72) {
        return out;
    }
    // 世界空间对称切平面距离（<= 0.5·voxel）+ 欧氏距离（<= 2.0·voxel）反遮挡检验，避免远近景 NDC 深度尺度失真。
    let delta = p - prev_guide_pos.xyz;
    let plane_dist = max(abs(dot(delta, n)), abs(dot(delta, prev_norm)));
    let max_dist = voxel * 2.0;
    if (plane_dist > voxel * 0.5 || dot(delta, delta) > max_dist * max_dist) {
        return out;
    }
    let hist = textureLoad(scgi_l0_hist, low, 0);
    // 覆盖率 <= 0 表示天空/体积外或查表未命中，不能作为历史种子。
    if (!(hist.a > 0.0)) {
        return out;
    }
    let l0 = hist.rgb * GI_INV_PRE_EXPOSURE;
    // NaN / Inf 与量级兜底：坏值会把 patch 的时域均值拖成垃圾，宁可退回 IBL 种子。
    if (any(l0 != l0) || any(abs(l0) > vec3f(1e7))) {
        return out;
    }
    let l1x_tex = textureLoad(scgi_l1x_hist, low, 0);
    let l1x_enc = l1x_tex.rgb;
    let l1y_enc = textureLoad(scgi_l1y_hist, low, 0).rgb;
    let l1z_enc = textureLoad(scgi_l1z_hist, low, 0).rgb;
    out.irradiance.l0 = vec4f(l0, 0.0);
    out.irradiance.l1x = vec4f(l1_decode_rgb(l1x_enc, l0), 0.0);
    out.irradiance.l1y = vec4f(l1_decode_rgb(l1y_enc, l0), 0.0);
    out.irradiance.l1z = vec4f(l1_decode_rgb(l1z_enc, l0), 0.0);
    out.sky_open = clamp(l1x_tex.a, 0.0, 1.0);
    out.accepted = 1u;
    return out;
}

fn select_seed(p: vec3f, n: vec3f, voxel: f32) -> HistorySeed {
    // 优先尝试上一帧屏幕历史种子，命中时直接跳过 GlobalProbe 16 桶查表。
    if ((gi.ring.z & 2u) != 0u) {
        let history = history_seed(p, n, voxel);
        if (history.accepted != 0u) {
            atomicAdd(&counters[7], 1u);
            return history;
        }
    }
    var out: HistorySeed;
    out.irradiance = seed_irradiance(n);
    out.sky_open = 0.0;
    out.accepted = 0u;
    return out;
}

// Kensler 周期游走无死循环伪随机双射置换（严格 1-to-1 覆盖 0..len-1）：
// 将同 workgroup 64 线程均匀打散到全屏 2D 网格，消除 cell_marks 写竞争与满池水平条带空洞。
fn random_permute(idx: u32, len: u32, seed: u32) -> u32 {
    if (len <= 1u) {
        return 0u;
    }
    var w = len - 1u;
    w = w | (w >> 1u);
    w = w | (w >> 2u);
    w = w | (w >> 4u);
    w = w | (w >> 8u);
    w = w | (w >> 16u);
    let seed_mod = seed % len;
    var i = idx;
    for (var iter = 0u; iter < 32u; iter = iter + 1u) {
        i = i ^ seed;
        i = i * 0xe170893du;
        i = i ^ (seed >> 16u);
        i = i ^ ((i & w) >> 4u);
        i = i ^ (seed >> 8u);
        i = i * 0x0929eb3fu;
        i = i ^ (seed >> 23u);
        i = i ^ ((i & w) >> 1u);
        i = i * (1u | (seed >> 27u));
        i = i * 0x6935fa69u;
        i = i ^ ((i & w) >> 11u);
        i = i * 0x74dcb303u;
        i = i ^ ((i & w) >> 2u);
        i = i * 0x9e501cc3u;
        i = i ^ ((i & w) >> 2u);
        i = i * 0xc860a3dfu;
        i = i & w;
        i = i ^ (i >> 5u);
        if (i < len) {
            return (i + seed_mod) % len;
        }
    }
    return (idx + seed_mod) % len;
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let total = push.low_w * push.low_h;
    if (gid.x >= total) {
        return;
    }
    let perm_seed = low_bias_hash_32(push.frame_index ^ 0x9e3779b9u);
    let shuffled = random_permute(gid.x, total, perm_seed);
    let low_coord = vec2u(shuffled % push.low_w, shuffled / push.low_w);
    let full_coord = low_to_full(low_coord, seed_subsample(push.frame_index));
    let full_x = full_coord.x;
    let full_y = full_coord.y;
    if (full_x >= push.full_w || full_y >= push.full_h) {
        return;
    }
    let pixel = vec2i(i32(full_x), i32(full_y));
    let depth = textureLoad(depth_tex, pixel, 0).r;
    if (depth <= 0.0) {
        return;
    }
    let full = vec2f(f32(push.full_w), f32(push.full_h));
    // 1/4 像素中心 → 全分辨率像素中心 → uv（+0.5 不能省：直接拿整数坐标当 uv 会偏半像素）
    let uv = (vec2f(f32(full_x), f32(full_y)) + vec2f(0.5)) / full;
    let p = world_from_depth(uv, depth, frame.inv_view_proj);

    var n = vec3f(0.0);
    if (push.normal_source == 1u) {
        let nr = textureLoad(normal_tex, pixel, 0).xyz;
        if (dot(nr, nr) >= 1e-8) {
            n = face_forward(normalize(nr), frame.camera_pos.xyz - p);
        }
    } else {
        // flat_normal_tex 已在 FP32 下完成朝相机翻正；仅归一化不二次翻面，避免 SNORM 量化令极掠射面反向。
        let fn_raw = textureLoad(flat_normal_tex, pixel, 0).xyz;
        if (dot(fn_raw, fn_raw) >= 1e-8) {
            n = normalize(fn_raw);
        } else {
            let nr = textureLoad(normal_tex, pixel, 0).xyz;
            if (dot(nr, nr) >= 1e-8) {
                n = face_forward(normalize(nr), frame.camera_pos.xyz - p);
            }
        }
    }
    if (dot(n, n) < 1e-8) {
        return;
    }

    let center = gi.target_pos.xyz;
    let res = u32(gi.volume.y);
    let cascades = u32(gi.volume.z);
    let voxel_min = gi.volume.x;
    var cascade = resolve_cascade(center, p, voxel_min, res, cascades);
    if (cascade == INVALID_PATCH) {
        return;
    }
    // 级联交界窄带 [0.93R, 1.0R] 按时空蓝噪声叠加 16 帧周期黄金分割相位以线性概率 t 播种次粗级联；
    // 坑：不可用 frame & 1 奇偶切换，否则与 seed_subsample 模 2 同相锁死奇数列子像素。
    let r_fine = cascade_radius(voxel_size(voxel_min, cascade), res);
    let band_start = r_fine * 0.93;
    let dist = length(p - center);
    if (cascade + 1u < cascades && dist > band_start) {
        let t = (dist - band_start) / max(r_fine - band_start, 1e-4);
        let cycle = (push.frame_index >> 4u) & 255u;
        let dither = fract(
            gi_ign(vec2f(low_coord), push.frame_index & 15u) + f32(cycle) * 0.61803399,
        );
        if (dither < t) {
            cascade = cascade + 1u;
        }
    }
    let key = lookup_cell_key_at_cascade(p, n, cascade, voxel_min, res, gi.cascade_offsets);
    let cell = key.cell;
    let voxel = voxel_size(voxel_min, cascade);
    // 纪元标签必须每帧唯一且非 0（`frame * 2 + 1`），供已有槽单写者刷新与新槽分配共用仲裁。
    let epoch = push.frame_index * 2u + 1u;

    // —— 已有 patch：每帧经单写者纪元锁刷新为当帧随机获胜可见面，消除坏锚点锁死与动态残留 ——
    var existing = cell_patch[cell];
    if (existing != INVALID_PATCH && patch_cell[existing] != cell) {
        cell_patch[cell] = INVALID_PATCH;
        existing = INVALID_PATCH;
    }
    if (existing != INVALID_PATCH) {
        if (atomicExchange(&cell_marks[cell], epoch) != epoch) {
            let old_pos = patch_geometry[existing].position.xyz;
            let old_norm = patch_geometry[existing].normal.xyz;
            // 仅在场景/动态几何变动窗口内，沿法线跨层位移 > 0.20·voxel 时回退计数加速重收敛；
            // 静态场景下仍每帧随机刷新可见面锚点而不重置计数，保障曲面/阶梯体素稳定收敛。
            let dynamic_move = gi.scene_gate.w != 0u || gi.estimation_f.w > 0.05;
            if (dynamic_move && dot(old_norm, old_norm) >= 1e-4) {
                let old_n = normalize(old_norm);
                let plane_shift = max(abs(dot(p - old_pos, old_n)), abs(dot(p - old_pos, n)));
                if (plane_shift > voxel * 0.20) {
                    patch_statistics[existing].update_count = min(patch_statistics[existing].update_count, 4u);
                }
            }
            patch_geometry[existing].position = vec4f(p, 1.0);
            patch_geometry[existing].normal = vec4f(n, 0.0);
            patch_statistics[existing].heartbeat = push.frame_index & 0xFFFFu;
            patch_statistics[existing].state = patch_statistics[existing].state & ~0xFFu;
        }
        return;
    }

    // —— 新 cell：同帧同 cell 只有一个线程拿到分配权（纪元标签仲裁）——
    let previous = atomicExchange(&cell_marks[cell], epoch);
    if (previous == epoch) {
        return;
    }
    let capacity = u32(gi.volume.w);
    let slot = ring_append(capacity);
    if (slot == INVALID_PATCH) {
        atomicStore(&cell_marks[cell], 0u);
        atomicAdd(&counters[1], 1u);
        return;
    }
    let seed = select_seed(p, n, voxel);
    let seeded_from_history = seed.accepted;
    let irradiance = seed.irradiance;
    let heartbeat = push.frame_index & 0xFFFFu;
    patch_geometry[slot].position = vec4f(p, 1.0);
    patch_geometry[slot].normal = vec4f(n, 0.0);
    patch_irradiance0[slot] = irradiance;
    patch_irradiance1[slot] = irradiance;
    // b14/b15 随 patch 槽位复用，新身份清零完整 32-bit 帧戳（l0.w 与 l1x.w），防继承旧历史。
    filtered_irradiance0[slot] = irradiance;
    filtered_irradiance1[slot] = irradiance;
    filtered_irradiance1[slot].l0.w = 0.0;
    filtered_irradiance1[slot].l1x.w = 0.0;
    patch_statistics[slot].mean = vec4f(irradiance.l0.xyz, 0.0);
    patch_statistics[slot].variance = vec4f(0.0, 0.0, 0.0, seed.sky_open);
    patch_statistics[slot].state = 0u;
    patch_statistics[slot].request = 0u;
    // 历史种子通过世界空间切平面反遮挡校验后赋中等初始计数（min(12, update_max/2)），防首帧 2 根裸射线冲翻新槽。
    let seed_count = min(12u, max(u32(gi.frame.w) / 2u, 1u));
    patch_statistics[slot].update_count = select(0u, seed_count, seeded_from_history != 0u);
    patch_statistics[slot].heartbeat = heartbeat;
    patch_cell[slot] = cell;
    cell_patch[cell] = slot;
    // 将新分配槽并入本帧紧凑活跃表，并抬高下帧 eviction indirect 组数。
    let active_idx = atomicAdd(&dispatch_args[3], 1u);
    if (active_idx < capacity) {
        active_patches[active_idx] = slot;
        atomicMax(&dispatch_args[0], (active_idx + 64u) / 64u);
    }
    let flip = atomicLoad(&ring[0]);
    let rc = atomicLoad(&ring[4u + flip * 4u + 1u]);
    atomicMax(&dispatch_args[4], (rc + 63u) / 64u);
    atomicAdd(&counters[0], 1u);
    // 仅统计屏幕播种新槽（排除离屏 bounce_alloc），作为 seed.accept_rate 的精确分母。
    atomicAdd(&counters[4], 1u);
    let active_count = atomicAdd(&ring[1], 1u) + 1u;
    atomicMax(&ring[2], active_count);
}
