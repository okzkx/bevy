// 屏幕播种与分配（compute）：1/4 网格逐样本反投影 G-buffer 深度 → 平面法线 →
// 级联/桶/cell → 解析 patch（刷新或新分配）。只负责池槽分配与生命周期初始化。
//
// 接口：
// - set0 b0：每帧 UBO（inv_view_proj 反投影、ibl_enabled/ibl_mode/ibl_intensity 种子）。
// - set1 b1/b3：G-buffer normal（A/B 着色法线）与深度（只 textureLoad，绝不 filter——
//   D32 线性过滤不可依赖，平均后的深度反投影是错的几何）。
// - set2 b3/b4：IBL SH-L2 系数 / GlobalProbe 16 桶（种子基线；与 patch 的 RGBL1 同格式）。
// - set3 b0..b9：cell/patch 表、ring 配置、计数、GI UBO（布局见 common/gi/cell.wgsl）。
// - set4 b8..b15：上一帧 1/4 时域稳像辐照度与上一帧几何引导图（历史屏幕种子来源）。
// - push（var<immediate>，32B）：低/全分辨率尺寸 + 帧号 + 法线来源 + 历史有效性。
// #import core/frame
// #import gi/cell
// #import gi/compression
// #import gi/lookup
// #import gi/ring

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(3) var<storage, read> sh_coeffs: array<vec4f, 9>;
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

// 新 patch 的 IBL 漫反射基线种子（两种编码都给出 RGBL1 四系数；IBL 关 = 全 0）。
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
    if (frame.ibl_mode == 1u) {
        // 16 桶：直接取该方向桶的 RGBL1（求值式 l0 + l1·n，见 ibl.wgsl 的 probe16_eval）
        let base = direction_to_bucket_index(n, BUCKET_RESOLUTION) * 4u;
        out.l0 = probe_buckets[base] * intensity;
        out.l1x = probe_buckets[base + 1u] * intensity;
        out.l1y = probe_buckets[base + 2u] * intensity;
        out.l1z = probe_buckets[base + 3u] * intensity;
    } else {
        // SH-L2 只取 l=0/l=1 带（高阶折进 l0 会改变近场各向异性，故只丢不折）；
        // 系数已折余弦卷积 A_l 与 Y 基常数，l1 的 0.48860251 是 Y1 基函数常数。
        out.l0 = vec4f(sh_coeffs[0].rgb * 0.28209479 * intensity, 0.0);
        out.l1x = vec4f(sh_coeffs[3].rgb * 0.48860251 * intensity, 0.0);
        out.l1y = vec4f(sh_coeffs[1].rgb * 0.48860251 * intensity, 0.0);
        out.l1z = vec4f(sh_coeffs[2].rgb * 0.48860251 * intensity, 0.0);
    }
    return out;
}

// 上一帧的屏幕辐照度种子：按上一帧 view_proj 重投影至 1/4 历史目标，
// 并用上一帧 FP32 深度与法线做严格反遮挡检验，通过则直接作为新 patch 种子，否则回退 IBL。
struct HistorySeed {
    irradiance: PatchIrradiance,
    accepted: u32,
}

fn history_seed(p: vec3f, n: vec3f) -> HistorySeed {
    var out: HistorySeed;
    out.irradiance.l0 = vec4f(0.0);
    out.irradiance.l1x = vec4f(0.0);
    out.irradiance.l1y = vec4f(0.0);
    out.irradiance.l1z = vec4f(0.0);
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
    // 1/4 FP32 深度 + 法线一致性反遮挡检验：前景移开露出背景时立刻拒收旧前景亮色，彻底消除拖影。
    let prev_guide_pos = textureLoad(scgi_prev_guide_pos, low, 0);
    let prev_depth = prev_guide_pos.w;
    if (!(prev_depth > 0.0)) {
        return out;
    }
    if (abs(ndc.z - prev_depth) > 0.05 * max(ndc.z, prev_depth)) {
        return out;
    }
    let prev_norm = textureLoad(scgi_prev_guide_norm, low, 0).xyz;
    if (dot(prev_norm, n) < 0.7) {
        return out;
    }
    let hist = textureLoad(scgi_l0_hist, low, 0);
    // 覆盖率 = 该格上一帧有可用缓存；0 表示"缓存空、合成端退回 IBL"，这种值不能当种子。
    if (!(hist.a > 0.0)) {
        return out;
    }
    let l0 = hist.rgb * GI_INV_PRE_EXPOSURE;
    // NaN / Inf 与量级兜底：坏值会把 patch 的时域均值拖成垃圾，宁可退回 IBL 种子。
    if (any(l0 != l0) || any(abs(l0) > vec3f(1e7))) {
        return out;
    }
    let l1x_enc = textureLoad(scgi_l1x_hist, low, 0).rgb;
    let l1y_enc = textureLoad(scgi_l1y_hist, low, 0).rgb;
    let l1z_enc = textureLoad(scgi_l1z_hist, low, 0).rgb;
    out.irradiance.l0 = vec4f(l0, 0.0);
    out.irradiance.l1x = vec4f(l1_decode_rgb(l1x_enc, l0), 0.0);
    out.irradiance.l1y = vec4f(l1_decode_rgb(l1y_enc, l0), 0.0);
    out.irradiance.l1z = vec4f(l1_decode_rgb(l1z_enc, l0), 0.0);
    out.accepted = 1u;
    return out;
}

fn select_seed(p: vec3f, n: vec3f) -> HistorySeed {
    // 优先尝试上一帧屏幕历史种子，命中时直接跳过 IBL SH/16 桶查表。
    if ((gi.ring.z & 2u) != 0u) {
        let history = history_seed(p, n);
        if (history.accepted != 0u) {
            atomicAdd(&counters[7], 1u);
            return history;
        }
    }
    var out: HistorySeed;
    out.irradiance = seed_irradiance(n);
    out.accepted = 0u;
    return out;
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let total = push.low_w * push.low_h;
    if (gid.x >= total) {
        return;
    }
    // 处理序轮转：低分辨率像素序按帧号平移（双射），池将满时"哪些 cell 先拿预算"
    // 不固定偏向屏幕某角。子像素轮转 = 4×4 块内 16 帧走遍。
    let rotated = (gid.x + push.frame_index * 2654435761u) % total;
    let low_coord = vec2u(rotated % push.low_w, rotated / push.low_w);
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
    let texel = vec2f(1.0) / full;

    var n = vec3f(0.0);
    if (push.normal_source == 1u) {
        n = textureLoad(normal_tex, pixel, 0).xyz;
    } else {
        let d_left = textureLoad(depth_tex, pixel + vec2i(-1, 0), 0).r;
        let d_right = textureLoad(depth_tex, pixel + vec2i(1, 0), 0).r;
        let d_up = textureLoad(depth_tex, pixel + vec2i(0, -1), 0).r;
        let d_down = textureLoad(depth_tex, pixel + vec2i(0, 1), 0).r;
        n = flat_normal(
            p, uv, texel, depth, d_left, d_right, d_down, d_up,
            frame.inv_view_proj, frame.camera_pos.xyz,
        );
        // 深度断层/薄轮廓处回退 G-buffer 着色法线，不丢弃边缘像素。
        if (dot(n, n) < 1e-8) {
            n = textureLoad(normal_tex, pixel, 0).xyz;
        }
    }
    if (dot(n, n) < 1e-8) {
        return;
    }
    n = normalize(n);
    // 与平面法线、IBL 与屏幕求值同一半球：双面几何背面也要朝可见侧播种。
    if (dot(n, frame.camera_pos.xyz - p) < 0.0) {
        n = -n;
    }

    let center = gi.target_pos.xyz;
    let res = u32(gi.volume.y);
    let cascades = u32(gi.volume.z);
    let voxel_min = gi.volume.x;
    var cascade = resolve_cascade(center, p, voxel_min, res, cascades);
    if (cascade == INVALID_PATCH) {
        return;
    }
    // 级联交界窄带 [0.88R, 1.0R] 奇帧兼顾次粗级联播种，保证边界平滑抖动双侧均有缓存。
    let r_fine = cascade_radius(voxel_size(voxel_min, cascade), res);
    if (cascade + 1u < cascades && (push.frame_index & 1u) == 1u && length(p - center) > r_fine * 0.88) {
        cascade = cascade + 1u;
    }
    let key = lookup_cell_key_at_cascade(p, n, cascade, voxel_min, res, gi.cascade_offsets);
    let cell = key.cell;

    // —— 已有 patch：锁稳 patch_geometry（防每帧多线程竞写抖动射线起点），仅大漂移时修正 ——
    var existing = cell_patch[cell];
    if (existing != INVALID_PATCH && patch_cell[existing] != cell) {
        cell_patch[cell] = INVALID_PATCH;
        existing = INVALID_PATCH;
    }
    if (existing != INVALID_PATCH) {
        // 已分配槽：法线退化立即修复；初期未稳定前（update_count < 8）若同平面新像素明显更接近体素中心，
        // 经单写者纪元锁温和拉向中心，消除初扫落在路沿倒角/接缝处的坏锚点永久锁死。
        let old_norm = patch_geometry[existing].normal.xyz;
        if (dot(old_norm, old_norm) < 1e-4) {
            patch_geometry[existing].position = vec4f(p, 1.0);
            patch_geometry[existing].normal = vec4f(n, 0.0);
        } else if (patch_statistics[existing].update_count < 8u) {
            let old_pos = patch_geometry[existing].position.xyz;
            let old_n = normalize(old_norm);
            let voxel = voxel_size(voxel_min, cascade);
            if (dot(old_n, n) >= 0.92 && abs(dot(p - old_pos, old_n)) <= voxel * 0.15) {
                let offset = gi.cascade_offsets[cascade].xyz;
                let pv = volume_position(voxel_warp_position(p, n, voxel), voxel, offset, i32(res));
                let v_center = volume_world_center(pv, offset, voxel, i32(res));
                let new_d2 = dot(p - v_center, p - v_center);
                let old_d2 = dot(old_pos - v_center, old_pos - v_center);
                if (new_d2 + voxel * voxel * 0.04 < old_d2) {
                    let epoch = push.frame_index * 2u + 1u;
                    if (atomicExchange(&cell_marks[cell], epoch) != epoch) {
                        patch_geometry[existing].position = vec4f(mix(old_pos, p, 0.5), 1.0);
                        patch_geometry[existing].normal = vec4f(normalize(mix(old_n, n, 0.25)), 0.0);
                    }
                }
            }
        }
        patch_statistics[existing].heartbeat = push.frame_index & 0xFFFFu;
        patch_statistics[existing].state = patch_statistics[existing].state & ~0xFFu;
        return;
    }

    // —— 新 cell：同帧同 cell 只有一个线程拿到分配权（纪元标签仲裁）——
    // 标签必须是"每帧唯一且非 0"：`帧号 | 1` 会让相邻的偶数帧与奇数帧算出同一个标签，
    // 于是奇数帧的分配全部被判成"已有人抢到"而直接 return，新 cell 只能隔帧建立。
    // 静态场景里被回收的 cell 因此隔帧缺一次映射，屏幕 gather 的 1/4 块就在
    // "有缓存 E"与"空"之间整块跳（实测 0 ↔ 600）。
    let epoch = push.frame_index * 2u + 1u;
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
    let seed = select_seed(p, n);
    let seeded_from_history = seed.accepted;
    let irradiance = seed.irradiance;
    let heartbeat = push.frame_index & 0xFFFFu;
    patch_geometry[slot].position = vec4f(p, 1.0);
    patch_geometry[slot].normal = vec4f(n, 0.0);
    patch_irradiance0[slot] = irradiance;
    patch_irradiance1[slot] = irradiance;
    // b14/b15 跟着 patch 身份复用，首次估计不能继承此槽上一条 patch 的历史。
    filtered_irradiance0[slot] = irradiance;
    filtered_irradiance1[slot] = irradiance;
    filtered_irradiance1[slot].l0.w = 0.0;
    patch_statistics[slot].mean = vec4f(irradiance.l0.xyz, 0.0);
    patch_statistics[slot].variance = vec4f(0.0);
    patch_statistics[slot].state = 0u;
    patch_statistics[slot].request = 0u;
    // 历史种子通过反遮挡后只赋低初始计数（3），既免首帧闪黑又可在 15~30 帧内快速收敛到真值。
    patch_statistics[slot].update_count = select(0u, min(3u, u32(gi.frame.w)), seeded_from_history != 0u);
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
    let active_count = atomicAdd(&ring[1], 1u) + 1u;
    atomicMax(&ring[2], active_count);
}
