// 只读查表基座：世界位置 + 法线 → cell 定位链与 patch 辐照度求值（纯函数，无 @group/@binding）。
// 供屏幕查表与辐射估计共用，保证桶归属与级联边界口径同源。
// #import core/math
// #import gi/cell

// 定位结果。`cascade == INVALID_PATCH` 表示位置在 Volume 外（屏幕侧据此写 a = 0 回 IBL）。
struct LookupKey {
    // 级联号；INVALID_PATCH = Volume 外。
    cascade: u32,
    // cell 表线性下标（级联 × 存储槽 × 方向桶三者折叠）。
    cell: u32,
    // 命中的方向桶号（0..BUCKETS_PER_CELL），调试视图与读数用。
    bucket: u32,
}

// 在指定级联下定位 cell（支持向上粗级联回退与边界平滑过渡）。
fn lookup_cell_key_at_cascade(
    p: vec3f,
    n: vec3f,
    cascade: u32,
    voxel_min: f32,
    res: u32,
    offsets: array<vec4i, MAX_CASCADES>,
) -> LookupKey {
    var key: LookupKey;
    key.cascade = cascade;
    let voxel = voxel_size(voxel_min, cascade);
    let offset = offsets[cascade].xyz;
    let p_warped = voxel_warp_position(p, n, voxel);
    let pv = volume_position(p_warped, voxel, offset, i32(res));
    let storage = volume_to_storage(pv, offset, i32(res));
    let bucket = direction_to_bucket_index(n, BUCKET_RESOLUTION);
    key.bucket = bucket;
    key.cell = cell_index(cascade, storage, bucket, res);
    return key;
}

// 屏幕时空蓝噪声近似（Interleaved Gradient Noise），范围 [0, 1)。
fn gi_ign(pixel: vec2f, frame_index: u32) -> f32 {
    let shift = f32(frame_index & 63u) * 5.588238;
    let p = pixel + vec2f(shift, shift * 0.618034);
    return ign_noise(p);
}

// 带边界窄带抖动的级联解析：在级联外缘 [0.88R, 1.0R] 内按蓝噪声平滑过渡至次粗级联，消同心接缝。
fn resolve_cascade_dithered(
    center: vec3f,
    p: vec3f,
    voxel_min: f32,
    res: u32,
    cascades: u32,
    dither: f32,
) -> u32 {
    let dist = length(p - center);
    for (var i = 0u; i < cascades; i = i + 1u) {
        let r = cascade_radius(voxel_size(voxel_min, i), res);
        if (dist < r) {
            if (i + 1u < cascades) {
                let band_start = r * 0.88;
                if (dist > band_start) {
                    let t = (dist - band_start) / max(r - band_start, 1e-4);
                    if (dither < t) {
                        return i + 1u;
                    }
                }
            }
            return i;
        }
    }
    return INVALID_PATCH;
}

// Volume 最外层 10% 半径平滑淡出系数 [0, 1]，在体积边界柔和过渡回 IBL 消除硬悬崖。
fn outer_volume_fade(center: vec3f, p: vec3f, voxel_min: f32, res: u32, cascades: u32) -> f32 {
    if (cascades == 0u) {
        return 0.0;
    }
    let outer_r = cascade_radius(voxel_size(voxel_min, cascades - 1u), res);
    let dist = length(p - center);
    return 1.0 - smoothstep(outer_r * 0.90, outer_r, dist);
}

// 查到的 patch 辐照度按法线求值：E(n) = max(l0 + l1·n, 0)。
// 基常数与余弦卷积已折入存储值，求值后裁负阻断低阶 SH 负瓣，反射端仅另乘 `albedo / π`。
fn lookup_eval(irr: PatchIrradiance, n: vec3f) -> vec3f {
    return max(
        irr.l0.xyz
            + irr.l1x.xyz * n.x
            + irr.l1y.xyz * n.y
            + irr.l1z.xyz * n.z,
        vec3f(0.0),
    );
}

// ---- 1/4 屏幕网格映射（播种与屏幕引导共享同一子像素双射）----
// 每帧在 4×4 块内走一个子像素：sub = (frame·7) mod 16，列 = sub%4、行 = sub/4。
// CPU 镜像测试见 `ash_render_features::gi::config::volume::seed_subsample`。
const QUARTER_BLOCK: u32 = 4u;
const QUARTER_SUBSAMPLES: u32 = QUARTER_BLOCK * QUARTER_BLOCK;

// 本帧被播种的子像素在块内的（列, 行）。
fn seed_subsample(frame_index: u32) -> vec2u {
    let sub = (frame_index * 7u) % QUARTER_SUBSAMPLES;
    return vec2u(sub % QUARTER_BLOCK, sub / QUARTER_BLOCK);
}

// 1/4 像素 + 块内偏移 → 全分辨率像素（等价于 `full = low*4 + sub`）。
fn low_to_full(low: vec2u, sub: vec2u) -> vec2u {
    return low * QUARTER_BLOCK + sub;
}
