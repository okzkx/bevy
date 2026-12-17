// 9.5 表面缓存格子系统公共片段：Volume/cell 换算、深度重建、调试视图调色。
// 只放纯函数与跨端结构定义，不声明任何 @group/@binding；播种（patch_alloc）、
// 回收三件（scrolling/eviction/defrag）与调试视图（patch_view）共用同一份算术。
//
// 表面缓存格子/体素定位口径（纯函数与跨端结构定义）：
// - 一条 patch 的身份 = (级联, 世界体素, 方向桶)；世界体素 → 存储槽的映射与相机位置无关
//   （级联偏移在代数上被消掉，见 volume_to_storage 注释）。
// - 级联归属用球判据（距离 < voxel·(res/2−0.5)），存储是立方体，角落 cell 判出界不分配。
// - 方向桶复用 octahedral.wgsl 的 4×4 八面体映射（16 桶），不另写一份。
// #import core/octahedral

// patch 池空槽哨兵（cell→patch 与 patch→cell 双向都用它）。
const INVALID_PATCH: u32 = 0xFFFFFFFFu;
// 方向桶网格边长与每 cell 桶数（与 octahedral 的 res 参数、宿主常量同值）。
const BUCKET_RESOLUTION: u32 = 4u;
const BUCKETS_PER_CELL: u32 = BUCKET_RESOLUTION * BUCKET_RESOLUTION;
// 级联数上限（GI UBO 的级联偏移数组长度）。
const MAX_CASCADES: u32 = 8u;
// 深度不连续剔除门限：与 Rust 镜像 `volume::DEPTH_EDGE_RELATIVE` 严格一致。
const DEPTH_EDGE_RELATIVE: f32 = 0.015;
// 体素微偏置比例：沿表面法线推出 0.1 个体素边长，消除整数坐标建筑墙/地面的体素 Z-fighting。
const VOXEL_WARP_SCALE: f32 = 0.1;
// 屏幕 RGBA16F 目标的稳态预曝光缩放（0.01 = 1/100）：将 [0.006 lx .. 6,550,000 lx] 全部压入
// FP16 正规数区，100,000 lx 户外直光零 Inf/NaN 且 L=1 常量天空保持全 10-bit 尾数精度。
const GI_PRE_EXPOSURE: f32 = 0.01;
const GI_INV_PRE_EXPOSURE: f32 = 100.0;

// ---- 跨端记录结构（Rust 镜像在 src/render/resident/tables/surface_cache.rs）----

// patch 几何：位置 + 平面法线（w 未用）。
struct PatchGeometry {
    position: vec4f,
    normal: vec4f,
}

// patch 辐照度：RGBL1 四系数（l0 / l1x / l1y / l1z，分量序 x/y/z，与 IBL 探针一致）。
struct PatchIrradiance {
    l0: vec4f,
    l1x: vec4f,
    l1y: vec4f,
    l1z: vec4f,
}

// patch 统计：均值/方差 + 状态/请求/更新计数/心跳（48B）。
struct PatchStatistics {
    mean: vec4f,
    variance: vec4f,
    // state 低 8 位 = rank（屏幕播种为 0，bounce 分配请求抬至 1）。
    state: u32,
    // 分配请求状态位（防并发重复请求）。
    request: u32,
    // 已更新次数（9.5 恒 0，种子未参与时域混合）。
    update_count: u32,
    // 心跳帧号低 16 位：淘汰距离按模 65536 的最短距算。
    heartbeat: u32,
}

// 每帧 GI 参数（宿主每帧整份写；304B，偏移见 surface_cache.rs 的静态断言表）。
struct GiUniforms {
    // 上一帧 view_proj（历史种子重投影用）。
    prev_view_proj: mat4x4f,
    // xyz = Volume 焦点（= 主相机世界位置）。
    target_pos: vec4f,
    // x = 最细级体素边长（米）；y = res；z = 级联数；w = patch 池容量。
    volume: vec4f,
    // 各级整数体素偏移（xyz；w 留用）。
    cascade_offsets: array<vec4i, MAX_CASCADES>,
    // x = 本帧整理的波数；y = 法线来源（0 平面 / 1 着色）；
    // z = 播种位域（bit0 分配/种子总开关、bit1 历史屏幕辐照度种子）；
    // w = bounce 申请开关（0 = 只读多跳不申请 bounce patch）。
    ring: vec4u,
    // x = 帧号；y = 淘汰年龄门限（帧）；z = bounce 开关；w = updateMax。
    frame: vec4u,
    // 估计参数（u32 组）：x = 样本档；y = 预热倍率；z = 多跳开关；w = 光源清单长度。
    estimation: vec4u,
    // 估计参数（f32 组）：x = 短时滞后；y = 自发光强度倍数；zw 保留。
    estimation_f: vec4f,
    // 光源侧清单：x = 光源紧凑表活灯数；y = 本帧清单条数；z = 轮转步长；w 保留。
    estimation_l: vec4u,
    // 场景增量重估与光照响应门控：x = 开关（1 = 只重估脏盒邻域）；y = 收敛门限；
    // z = 本帧脏盒条数（读 `patch_dirty[0..z]`，最多 12 条）；w 保留。
    scene_gate: vec4u,
}

// ---- 整数与体素算术 ----

// 正模：WGSL 的 % 对负输入保留符号，而存储槽要求落在 [0, m)。单测在 CPU 镜像里钉负输入。
fn pos_mod(a: i32, m: i32) -> i32 {
    let r = a % m;
    return select(r + m, r, r >= 0);
}

// 第 cascade 级体素边长：v_i = voxel_min · 2^i（voxel_min = Size/(Res·2^(C−1))）。
fn voxel_size(voxel_min: f32, cascade: u32) -> f32 {
    return voxel_min * exp2(f32(cascade));
}

// 级联球判据半径：配合 2-体素对齐滚动步长与 0.1 体素法线偏置，留足 1.5 体素安全余量防越界钳位。
fn cascade_radius(voxel: f32, res: u32) -> f32 {
    return voxel * max(f32(res) * 0.5 - 1.5, 0.5);
}

// 球判据：位置落在该级内 = 到 Volume 中心距离 < cascade_radius。
fn is_inside_cascade(center: vec3f, p: vec3f, voxel: f32, res: u32) -> bool {
    let radius = cascade_radius(voxel, res);
    let d = p - center;
    return dot(d, d) < radius * radius;
}

// 表面法线微偏置（GetVoxelWarpOffset）：避免位于整数/半米网格面上的墙/地面在相邻体素间抖动。
fn voxel_warp_position(p: vec3f, n: vec3f, voxel: f32) -> vec3f {
    return p + n * (voxel * VOXEL_WARP_SCALE);
}

// 从最细级起找第一个满足球判据的级联；都不满足返回 INVALID_PATCH。
fn resolve_cascade(center: vec3f, p: vec3f, voxel_min: f32, res: u32, cascades: u32) -> u32 {
    for (var i = 0u; i < cascades; i = i + 1u) {
        if (is_inside_cascade(center, p, voxel_size(voxel_min, i), res)) {
            return i;
        }
    }
    return INVALID_PATCH;
}

// 世界位置 → 体积坐标（clamp 到 [0, res)）：pv = int(p/v − offset + res/2)。
fn volume_position(p: vec3f, voxel: f32, offset: vec3i, res: i32) -> vec3i {
    let v = vec3i(floor(p / voxel)) - offset + vec3i(res / 2);
    return clamp(v, vec3i(0), vec3i(res - 1));
}

// 体积坐标 → 存储槽：storage = (pv + offset) mod res（有符号正模）。
// 代进去 offset 会被消掉：storage = (floor(p/v) + res/2) mod res，即"世界对齐的环形
// 瓦片"——相机移动不搬运数据，滚动只负责释放出界的槽。
fn volume_to_storage(pos_volume: vec3i, offset: vec3i, res: i32) -> vec3i {
    return vec3i(
        pos_mod(pos_volume.x + offset.x, res),
        pos_mod(pos_volume.y + offset.y, res),
        pos_mod(pos_volume.z + offset.z, res),
    );
}

// 存储槽 + 当前偏移 → 该槽代表的体积坐标：pv = (storage − offset) mod res。
// 滚动用它把槽换回世界位置做球判据。
fn storage_to_volume(storage: vec3i, offset: vec3i, res: i32) -> vec3i {
    return vec3i(
        pos_mod(storage.x - offset.x, res),
        pos_mod(storage.y - offset.y, res),
        pos_mod(storage.z - offset.z, res),
    );
}

// 体积坐标（pv）在体积空间里的世界位置：体素中心 = (pv − res/2 + 0.5 + offset)·v。
fn volume_world_center(pos_volume: vec3i, offset: vec3i, voxel: f32, res: i32) -> vec3f {
    let pv = vec3f(pos_volume) - vec3f(f32(res) * 0.5) + vec3f(0.5) + vec3f(offset);
    return pv * voxel;
}

// cell 线性化：cascadeBase + 16·(x·res² + y·res + z) + bucket（行主序，与 octahedral 一致）。
fn cell_index(cascade: u32, storage: vec3i, bucket: u32, res: u32) -> u32 {
    let plane = u32(storage.x) * res * res + u32(storage.y) * res + u32(storage.z);
    return cascade * (res * res * res * BUCKETS_PER_CELL) + BUCKETS_PER_CELL * plane + bucket;
}

fn cell_cascade(cell: u32, res: u32) -> u32 {
    return cell / (res * res * res * BUCKETS_PER_CELL);
}

fn cell_storage(cell: u32, res: u32) -> vec3i {
    let plane = (cell % (res * res * res * BUCKETS_PER_CELL)) / BUCKETS_PER_CELL;
    return vec3i(
        i32(plane / (res * res)),
        i32((plane / res) % res),
        i32(plane % res),
    );
}

fn cell_bucket(cell: u32) -> u32 {
    return cell % BUCKETS_PER_CELL;
}

// 心跳/帧号回绕：16 位模距离（直接相减会在约 18 分钟处把全场同时判为超龄）。
fn heartbeat_age(frame_index: u32, heartbeat: u32) -> u32 {
    return (frame_index - heartbeat) & 0xFFFFu;
}

// ---- 深度重建 ----

// 深度反投影：uv → shader-NDC（uv.y = 0.5 − 0.5·ndc.y 的逆变换）→ clip → world。
fn world_from_depth(uv: vec2f, depth: f32, inv_view_proj: mat4x4f) -> vec3f {
    let ndc = vec3f(uv.x * 2.0 - 1.0, 1.0 - 2.0 * uv.y, depth);
    let world = inv_view_proj * vec4f(ndc, 1.0);
    return world.xyz / world.w;
}

// 相邻深度是否可参与差分：0 = 背景，相对差超过门限 = 不连续（前景/背景交界）。
fn depth_neighbor_ok(d0: f32, d: f32) -> bool {
    return d > 0.0 && abs(d - d0) <= DEPTH_EDGE_RELATIVE * d0;
}

// 深度差分重建平面法线：内部仍要求两侧 tap 有效；仅视口边缘用有效内侧的单边差分。
// 不能把视口外 tap 当作背景导致边列永远无缓存，也不能把 clamped 深度当成真实外侧 tap。
// 几何断层仍拒绝；差分退化返回零，法线统一翻到视向侧。
fn flat_normal(
    p: vec3f,
    uv: vec2f,
    texel: vec2f,
    d0: f32,
    d_left: f32,
    d_right: f32,
    d_down: f32,
    d_up: f32,
    inv_view_proj: mat4x4f,
    camera_pos: vec3f,
) -> vec3f {
    var t = vec3f(0.0);
    var b = vec3f(0.0);
    if (uv.x >= texel.x && uv.x <= 1.0 - texel.x
        && depth_neighbor_ok(d0, d_left) && depth_neighbor_ok(d0, d_right)) {
        let p_left = world_from_depth(uv - vec2f(texel.x, 0.0), d_left, inv_view_proj);
        let p_right = world_from_depth(uv + vec2f(texel.x, 0.0), d_right, inv_view_proj);
        t = p_right - p_left;
    } else if (uv.x < texel.x && uv.x + texel.x <= 1.0 && depth_neighbor_ok(d0, d_right)) {
        t = world_from_depth(uv + vec2f(texel.x, 0.0), d_right, inv_view_proj) - p;
    } else if (uv.x > 1.0 - texel.x && uv.x - texel.x >= 0.0 && depth_neighbor_ok(d0, d_left)) {
        t = p - world_from_depth(uv - vec2f(texel.x, 0.0), d_left, inv_view_proj);
    }
    if (uv.y >= texel.y && uv.y <= 1.0 - texel.y
        && depth_neighbor_ok(d0, d_up) && depth_neighbor_ok(d0, d_down)) {
        let p_up = world_from_depth(uv - vec2f(0.0, texel.y), d_up, inv_view_proj);
        let p_down = world_from_depth(uv + vec2f(0.0, texel.y), d_down, inv_view_proj);
        b = p_down - p_up;
    } else if (uv.y < texel.y && uv.y + texel.y <= 1.0 && depth_neighbor_ok(d0, d_down)) {
        b = world_from_depth(uv + vec2f(0.0, texel.y), d_down, inv_view_proj) - p;
    } else if (uv.y > 1.0 - texel.y && uv.y - texel.y >= 0.0 && depth_neighbor_ok(d0, d_up)) {
        b = p - world_from_depth(uv - vec2f(0.0, texel.y), d_up, inv_view_proj);
    }
    if (dot(t, t) < 1e-12 || dot(b, b) < 1e-12) {
        return vec3f(0.0);
    }
    let cross_normal = cross(t, b);
    if (dot(cross_normal, cross_normal) < 1e-24) {
        return vec3f(0.0);
    }
    var n = normalize(cross_normal);
    if (dot(n, camera_pos - p) < 0.0) {
        n = -n;
    }
    return n;
}
