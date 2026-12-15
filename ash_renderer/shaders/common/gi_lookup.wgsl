// 9.7 只读查表基座：世界位置 + 法线 → cell 的定位链，以及"查到的 patch 如何求值"。
// 只放纯函数，不声明任何 @group/@binding（与 gi_cell.wgsl 头注同一纪律）——所以这里
// 到 cell 索引为止，cell→patch 与 patch→rank 那两步由各入口自己读表后回传。
//
// 为什么单独抽一层：9.6 的 cache_evaluate 已把整链写完但带 bounce 分配副作用，9.7 的
// 屏幕查表要**只读**版；复制一份必然漂移（桶归属或取整口径一改就两套真相），所以抽成
// 这里一份，estimation 调它再叠自己的副作用（行为逐位不变）。
//
// 采样规则与屏幕侧四级滤波的 Unity 依据见笔记《Unity SCGI 实现》与
// 《SCGI 间接光注入端》；9.7 施工计划 §0.0/§9.7.1 是本文件的口径来源。
// #import gi_cell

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

// 定位链：球判据选最细级联 → 法线体素微偏置 → 体积坐标 → 存储槽 → 旋转八面体方向桶 → cell。
fn lookup_cell_key(
    p: vec3f,
    n: vec3f,
    center: vec3f,
    voxel_min: f32,
    res: u32,
    cascades: u32,
    offsets: array<vec4i, MAX_CASCADES>,
) -> LookupKey {
    var key: LookupKey;
    let cascade = resolve_cascade(center, p, voxel_min, res, cascades);
    if (cascade == INVALID_PATCH) {
        key.cascade = INVALID_PATCH;
        key.cell = INVALID_PATCH;
        key.bucket = INVALID_PATCH;
        return key;
    }
    return lookup_cell_key_at_cascade(p, n, cascade, voxel_min, res, offsets);
}

// 屏幕时空蓝噪声近似（Interleaved Gradient Noise，Jimenez 2014），范围 [0, 1)。
fn gi_ign(pixel: vec2f, frame_index: u32) -> f32 {
    let shift = f32(frame_index & 63u) * 5.588238;
    let p = pixel + vec2f(shift, shift * 0.618034);
    return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715))));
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

// 查到的 patch 辐照度按法线求值：E(n) = l0 + l1·n。
// 基常数与余弦卷积都已折在存储值里，这里**不能**再乘 1/π 或再做一次余弦卷积——那是消费端
// `albedo · Fd_Lambert()` 的事（9.3 与 9.6 同一口径）。
fn lookup_eval(irr: PatchIrradiance, n: vec3f) -> vec3f {
    return irr.l0.xyz
        + irr.l1x.xyz * n.x
        + irr.l1y.xyz * n.y
        + irr.l1z.xyz * n.z;
}

// ---- 1/4 屏幕网格映射（gather 与播种必须同一份口径）----
// 播种每帧在 4×4 块里只走一个子像素：sub = (frame·7) mod 16，列 = sub%4、行 = sub/4。
// 16 帧走遍整块；7 与 16 互质保证是双射（不是来回两点）。CPU 镜像见
// `src/render/passes/gi/volume.rs` 的 `seed_subsample`（单测钉住两边同式）。
const QUARTER_BLOCK: u32 = 4u;
const QUARTER_SUBSAMPLES: u32 = QUARTER_BLOCK * QUARTER_BLOCK;

// 本帧被播种的子像素在块内的（列, 行）。
fn seed_subsample(frame_index: u32) -> vec2u {
    let sub = (frame_index * 7u) % QUARTER_SUBSAMPLES;
    return vec2u(sub % QUARTER_BLOCK, sub / QUARTER_BLOCK);
}

// 1/4 像素 + 块内偏移 → 全分辨率像素（等价于播种的 `full = low*4 + sub%4 / sub/4`）。
fn low_to_full(low: vec2u, sub: vec2u) -> vec2u {
    return low * QUARTER_BLOCK + sub;
}

// gather 的块内样本点：前三个是 9.7.4 定下的稳定取值（本帧播种的子像素、它的对角、
// 块心），第 4 个起按帧号轮转把块内其余子像素铺满——同一块在 16 帧内覆盖全部 16 个子像素。
//
// 为什么不按块心单点取：单点查到的 patch 与本帧播种落在的那格不是同一格，命中率会被
// 系统性低估（9.7 施工计划 §0.0 最后一行）。三点里只有"本帧播种点"与播种同格，另两点
// 是把该块内的样本摊开，降低单点噪声。
// 块心取 (1, 1)：4×4 的四个中心像素 (1,1)/(1,2)/(2,1)/(2,2) 等价，取左上那个与
// `low_to_full` 的整数算术一致。
//
// 10.8.4：样本上限从 3 提到 16（Unity `ScreenResolveLookup.compute` 的 `_SampleCount`
// 单调升到 16），**前三样本的取值与顺序逐位不变**，所以默认档（`lookup_samples = 3`）
// 的画面与 9.7.4 收官读数一致；多出来的样本是块内其余子像素的低差异摊开（不是按
// `cosSpread` 重加权的锥采样，权重仍是几何相似度 `scgi_geometry_weight`）。
const GATHER_SAMPLE_COUNT: u32 = 16u;

fn gather_sample_offsets(frame_index: u32) -> array<vec2u, GATHER_SAMPLE_COUNT> {
    let sub = seed_subsample(frame_index);
    let opposite = vec2u(
        QUARTER_BLOCK - 1u - sub.x,
        QUARTER_BLOCK - 1u - sub.y,
    );
    let center = vec2u(1u, 1u);
    var out: array<vec2u, GATHER_SAMPLE_COUNT>;
    out[0] = sub;
    out[1] = opposite;
    out[2] = center;
    // 第 4 个起：块内子像素按 (i - 3 + 帧号) 轮转，16 个位置恰好各出现一次。
    let phase = frame_index % QUARTER_SUBSAMPLES;
    for (var i = 3u; i < GATHER_SAMPLE_COUNT; i = i + 1u) {
        let k = (i - 3u + phase) % QUARTER_SUBSAMPLES;
        out[i] = vec2u(k % QUARTER_BLOCK, k / QUARTER_BLOCK);
    }
    return out;
}
