// GI 调试视图调色公共片段：供覆盖图（patch_view）与体素线框（voxel_wire）共用。
// 只包含调试色阶、视图路由与显示域编码，不引入任何运行时业务管线开销。
// #import core/color_space
// #import gi/cell

// 位置偏离阈值（体素倍数，离面垂直距离）：视图 7 以此为绿/黄/红分界。
const PATCH_DEVIATION_GREEN: f32 = 0.1;
const PATCH_DEVIATION_RED: f32 = 0.5;

// 整数哈希 → 伪随机颜色（cell 归属分区用）。
fn hash_color(h: u32) -> vec3f {
    var x = h * 747796405u + 2891336453u;
    x = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    x = (x >> 22u) ^ x;
    return vec3f(f32(x & 255u), f32((x >> 8u) & 255u), f32((x >> 16u) & 255u)) / 255.0;
}

// 16 桶调色：桶中心方向的 RGB 编码掺一点哈希，保证相邻桶不混淆。
fn bucket_color(bucket: u32) -> vec3f {
    let dir = bucket_index_to_direction(bucket, BUCKET_RESOLUTION);
    return abs(dir) * 0.75 + hash_color(bucket * 2654435761u) * 0.25;
}

// 级联六色（覆盖 1..6 级，粗级更暖）。
fn cascade_color(cascade: u32) -> vec3f {
    switch cascade {
        case 0u: { return vec3f(0.20, 0.75, 0.95); }
        case 1u: { return vec3f(0.30, 0.90, 0.35); }
        case 2u: { return vec3f(0.95, 0.80, 0.20); }
        case 3u: { return vec3f(0.95, 0.45, 0.20); }
        case 4u: { return vec3f(0.85, 0.25, 0.65); }
        default: { return vec3f(0.60, 0.30, 0.95); }
    }
}

// 心跳年龄：新绿 → 老红（阈值 = 淘汰门限）。
fn age_color(age: u32, evict_age: u32) -> vec3f {
    let t = clamp(f32(age) / max(f32(evict_age), 1.0), 0.0, 1.0);
    return mix(vec3f(0.15, 0.85, 0.20), vec3f(0.95, 0.15, 0.10), t);
}

// 覆盖状态（视图 1）：有 patch 绿 / 无 patch 红（出 Volume 的蓝由调用方先判）。
fn coverage_color(patch_index: u32) -> vec3f {
    return select(vec3f(0.90, 0.15, 0.12), vec3f(0.15, 0.85, 0.25), patch_index != INVALID_PATCH);
}

// 位置偏离（视图 7）：patch 位置到当前表面切平面的垂直距离 / 体素边长，
// 绿 < 0.1、黄 < 0.5、红更大。
fn deviation_color(deviation: f32) -> vec3f {
    if (deviation < PATCH_DEVIATION_GREEN) {
        return vec3f(0.15, 0.85, 0.25);
    }
    if (deviation < PATCH_DEVIATION_RED) {
        return vec3f(0.95, 0.80, 0.20);
    }
    return vec3f(0.90, 0.12, 0.10);
}

// 估计子视图输入（覆盖图与方片共用）。
struct EstimateViewInput {
    // 本格是否有 patch（避开 WGSL 保留字 active）。
    has_patch: bool,
    // rank（state 低 8 位）：0 屏幕播种 / 1 bounce 分配。
    rank: u32,
    // 已更新次数与该模式的更新目标。
    update_count: u32,
    update_max: u32,
    // 短期方差的 rgb 均值（E 的单位）。
    variance: f32,
    // 沿 patch 法线求值的辐照度 E(n)（l0 + l1·n）。
    irradiance: f32,
    // 数值告警状态：0 = 正常，1 = NaN（品红告警），2 = Inf/越界（纯绿告警）。
    irradiance_alert: u32,
    // 本帧样本档、帧稀释步长与本帧是否被跳过。
    samples: u32,
    stride: u32,
    skipped: bool,
}

// 样本档色阶：1 蓝 / 2 绿 / 4 黄 / 8 橙；被稀释跳过的 patch 压暗。
fn estimate_sample_color(samples: u32, stride: u32, skipped: bool) -> vec3f {
    var base = vec3f(0.15, 0.35, 0.95);
    if (samples >= 8u) {
        base = vec3f(0.98, 0.55, 0.10);
    } else if (samples >= 4u) {
        base = vec3f(0.95, 0.88, 0.20);
    } else if (samples >= 2u) {
        base = vec3f(0.20, 0.85, 0.35);
    }
    // 稀释越高整体越暗（stride = N 时亮度按 1/sqrt(N) 缩放）
    let dim = 1.0 / sqrt(f32(max(stride, 1u)));
    return select(base * dim, base * dim * 0.35, skipped);
}

// 辐照度色阶：对数映射到 [16, 8192] lx 区间，避免户外高光饱和发白。
fn irradiance_color(e: f32) -> vec3f {
    let t = clamp((log2(max(e, 1e-3)) - 4.0) / 9.0, 0.0, 1.0);
    return mix(vec3f(0.05, 0.05, 0.12), vec3f(0.95, 0.95, 0.85), t)
        + vec3f(0.15, 0.05, 0.0) * smoothstep(0.6, 1.0, t);
}

// 相对方差（CV²）色阶：绿（<=0.01 极稳）→ 黄（~0.16 中等）→ 红（>=2.56 高抖）。
fn variance_color(v: f32) -> vec3f {
    let t = clamp((log2(max(v, 1e-4)) - log2(0.01)) / 8.0, 0.0, 1.0);
    if (t < 0.5) {
        return mix(vec3f(0.15, 0.85, 0.25), vec3f(0.95, 0.85, 0.18), t * 2.0);
    }
    return mix(vec3f(0.95, 0.85, 0.18), vec3f(0.95, 0.15, 0.10), (t - 0.5) * 2.0);
}

// 收敛色阶：update_count / update_max 越接近 1 越亮（黑 = 刚出生）。
fn convergence_color(update_count: u32, update_max: u32) -> vec3f {
    let t = clamp(f32(update_count) / f32(max(update_max, 1u)), 0.0, 1.0);
    return mix(vec3f(0.08, 0.08, 0.10), vec3f(0.30, 0.95, 0.45), t);
}

// rank 色阶：0 绿（屏幕播种）/ 1 黄（bounce 分配）/ 其它红。
fn rank_color(rank: u32) -> vec3f {
    if (rank == 0u) {
        return vec3f(0.15, 0.85, 0.25);
    }
    if (rank == 1u) {
        return vec3f(0.95, 0.80, 0.20);
    }
    return vec3f(0.90, 0.15, 0.12);
}

fn irradiance_alert_color(alert: u32, e: f32) -> vec3f {
    if (alert == 1u) {
        return vec3f(1.0, 0.0, 1.0);
    }
    if (alert == 2u) {
        return vec3f(0.0, 1.0, 0.0);
    }
    return irradiance_color(e);
}

fn estimate_view_color(view: u32, input: EstimateViewInput) -> vec3f {
    switch view {
        case 9u: {
            if (!input.has_patch) {
                return vec3f(0.08);
            }
            return estimate_sample_color(input.samples, input.stride, input.skipped);
        }
        case 10u: {
            return select(
                vec3f(0.08),
                irradiance_alert_color(input.irradiance_alert, input.irradiance),
                input.has_patch,
            );
        }
        case 11u: { return select(vec3f(0.08), variance_color(input.variance), input.has_patch); }
        case 12u: {
            return select(vec3f(0.08), convergence_color(input.update_count, input.update_max), input.has_patch);
        }
        case 13u: {
            return select(
                vec3f(0.08),
                irradiance_alert_color(input.irradiance_alert, input.irradiance),
                input.has_patch,
            );
        }
        default: { return vec3f(0.0); }
    }
}

// 子视图统一调色（覆盖图与方片共用；视图 6 的顶部条只在覆盖图里另画）。
// 编号：0 关 / 1 覆盖 / 2 级联 / 3 桶 / 4 rank / 5 心跳 / 6 池水位 / 7 位置偏离 /
// 8 cell 归属 / 9 样本档与稀释 / 10 原始辐照度 / 11 方差 / 12 更新次数 / 13 滤波后世界辐照度。
fn view_color(
    view: u32,
    cell: u32,
    patch_index: u32,
    cascade: u32,
    bucket: u32,
    age: u32,
    evict_age: u32,
    deviation: f32,
    estimate: EstimateViewInput,
) -> vec3f {
    if (view >= 9u) {
        return estimate_view_color(view, estimate);
    }
    switch view {
        case 1u: { return coverage_color(patch_index); }
        case 2u: { return cascade_color(cascade); }
        case 3u: { return bucket_color(bucket); }
        case 4u: {
            if (patch_index == INVALID_PATCH) {
                return vec3f(0.08);
            }
            return rank_color(estimate.rank);
        }
        case 5u: {
            if (patch_index == INVALID_PATCH) {
                return vec3f(0.08);
            }
            return age_color(age, evict_age);
        }
        case 7u: {
            if (patch_index == INVALID_PATCH) {
                return vec3f(0.08);
            }
            return deviation_color(deviation);
        }
        case 8u: { return hash_color(cell / BUCKETS_PER_CELL); }
        default: { return hash_color(cell); }
    }
}

// 将显示域调试调色板精确解码至线性域（由交换链 SRGB 视图在写出时统一编码一次）。
fn display_to_linear(c: vec3f) -> vec3f {
    return srgb_decode(clamp(c, vec3f(0.0), vec3f(1.0)));
}
