// 八面体球↔方映射与 4×4 方向桶索引。GlobalProbe 与表面缓存 16 桶共用同一份映射。
//
// 方向落桶前施加固定正交旋转矩阵（`oct_rotate`，det = +1，R^T R = I），让 6 个世界
// 轴对齐法线（±X / ±Y / ±Z）全部远离 4×4 八面体网格缝线与角点（最小安全边距 > 0.076，
// 约 14°），彻底消除建筑正交墙面与地面在微扰下跨桶翻跳；反查桶心时乘转置逆矩阵还原。

fn oct_rotate(n: vec3f) -> vec3f {
    return vec3f(
        0.21965857 * n.x + 0.9524962 * n.y - 0.21095283 * n.z,
        -0.94151413 * n.x + 0.26361377 * n.y + 0.20990218 * n.z,
        0.2555411 * n.x + 0.15250825 * n.y + 0.9546937 * n.z,
    );
}

fn oct_unrotate(n: vec3f) -> vec3f {
    return vec3f(
        0.21965857 * n.x - 0.94151413 * n.y + 0.2555411 * n.z,
        0.9524962 * n.x + 0.26361377 * n.y + 0.15250825 * n.z,
        -0.21095283 * n.x + 0.20990218 * n.y + 0.9546937 * n.z,
    );
}

fn oct_wrap(v: vec2f) -> vec2f {
    return (1.0 - abs(v.yx)) * select(vec2f(-1.0), vec2f(1.0), v >= vec2f(0.0));
}

// 方向（单位向量）→ 方图坐标 [0,1]²。零向量按极小分母兜底，避免 NaN 扩散。
fn octahedral_sphere_to_square(n_in: vec3f) -> vec2f {
    let denominator = max(abs(n_in.x) + abs(n_in.y) + abs(n_in.z), 1e-20);
    let n = n_in / denominator;
    let xy = select(n.xy, oct_wrap(n.xy), n.z < 0.0);
    return xy * 0.5 + 0.5;
}

fn octahedral_square_to_sphere(f: vec2f) -> vec3f {
    let g = f * 2.0 - 1.0;
    var n = vec3f(g.x, g.y, 1.0 - abs(g.x) - abs(g.y));
    let t = clamp(-n.z, 0.0, 1.0);
    n.x += select(t, -t, n.x >= 0.0);
    n.y += select(t, -t, n.y >= 0.0);
    return normalize(n);
}

// 方向 → 桶索引（先施加正交偏转，再按行主序 y*res + x 落桶）。
fn direction_to_bucket_index(n: vec3f, res: u32) -> u32 {
    let square = octahedral_sphere_to_square(oct_rotate(n));
    let p = min(vec2u(square * f32(res)), vec2u(res - 1u));
    return p.y * res + p.x;
}

// 桶索引 → 桶中心方向（反投影后乘逆旋转回到世界空间）。
fn bucket_index_to_direction(index: u32, res: u32) -> vec3f {
    let p = vec2f(f32(index % res), f32(index / res));
    return normalize(oct_unrotate(octahedral_square_to_sphere((p + vec2f(0.5)) / f32(res))));
}
