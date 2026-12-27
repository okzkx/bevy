// 表面缓存格子系统公共片段：Volume/cell 换算与跨端结构定义。
// 只放纯函数与跨端结构定义，不声明任何 @group/@binding；播种（patch_alloc）、
// 回收三件（scrolling/eviction/defrag）与调试视图（patch_view）共用同一份算术。
//
// 表面缓存格子/体素定位口径：
// - 一条 patch 的身份 = (级联, 世界体素, 方向桶)；世界体素 → 存储槽的映射与相机位置无关。
// - 级联归属用球判据（距离 < voxel·(res/2−0.55)），存储是立方体，角落 cell 判出界不分配。
// - 方向桶复用 core/octahedral.wgsl 的 4×4 八面体映射（16 桶），不另写一份。
// #import core/frame
// #import core/math
// #import core/octahedral

// patch 池空槽哨兵（cell→patch 与 patch→cell 双向都用它）。
const INVALID_PATCH: u32 = 0xFFFFFFFFu;
// 方向桶网格边长与每 cell 桶数（与 octahedral 的 res 参数、宿主常量同值）。
const BUCKET_RESOLUTION: u32 = 4u;
const BUCKETS_PER_CELL: u32 = BUCKET_RESOLUTION * BUCKET_RESOLUTION;
// 级联数上限（GI UBO 的级联偏移数组长度）。
const MAX_CASCADES: u32 = 8u;
// Gautron 位置准周期微扰振幅：每轴 ±0.01 个体素边长（不依赖法线，避免薄墙两侧互相跨体素推挤）。
const VOXEL_WARP_AMPLITUDE: f32 = 0.01;

// ---- 跨端记录结构（宿主镜像见 `ash_render_features::gi::resources::table_schema`）----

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
    // 已更新次数（种子创建时清零，后续估计递增）。
    update_count: u32,
    // 心跳帧号低 16 位：淘汰距离按模 65536 的最短距算。
    heartbeat: u32,
}

// 每帧 GI 参数（宿主每帧整份写；320B，偏移由 HOST_LAYOUT_GATE 互证）。
struct GiUniforms {
    // 上一帧 view_proj（历史种子重投影用）。
    prev_view_proj: mat4x4f,
    // xyz = Volume 焦点（常规为相机位置，高空远距时平滑收向场景包围盒）。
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
    // 估计参数（u32 组）：x = 样本档；y = 预热倍率；z = 多跳开关；w 保留。
    estimation: vec4u,
    // 估计参数（f32 组）：x = 短时滞后；y = 自发光强度倍数；z = 太阳变化响应 [0..1]；w = 场景变化响应 [0..1]。
    estimation_f: vec4f,
    // 光源侧清单：x = 光源紧凑表活灯数；y = 本帧清单条数；z = 轮转步长；w = 预算参考活跃槽数（供诊断回读）。
    estimation_l: vec4u,
    // 场景增量重估与光照响应门控：x = 脏球邻域开关（1 = 脏球内温和回退计数并每帧优先估）；y = 收敛门限；
    // z = 本帧脏球条数（读 `patch_dirty[0..z]`，最多 24 条）；w = 强瞬态加速剩余帧数。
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

// 级联球判据半径：配合 1-体素对齐滚动步长（±0.5·v）与体素微扰（±0.01·v），留足 0.55 体素余量防越界钳位。
fn cascade_radius(voxel: f32, res: u32) -> f32 {
    return voxel * max(f32(res) * 0.5 - 0.55, 0.5);
}

// 球判据：位置落在该级内 = 到 Volume 中心距离 < cascade_radius。
fn is_inside_cascade(center: vec3f, p: vec3f, voxel: f32, res: u32) -> bool {
    let radius = cascade_radius(voxel, res);
    let d = p - center;
    return dot(d, d) < radius * radius;
}

// Gautron 仅依赖位置的准周期正弦微扰（±0.01·voxel）：
// 错开整数/半米建筑墙面与体素网格边界的重合，且独立于表面法线，防止薄墙正反面互推入对方体素。
fn voxel_warp_position(p: vec3f, voxel: f32) -> vec3f {
    let k = 1.0 / max(voxel, 1e-4);
    let phase_x = p.y * (1.713917 * k) + p.z * (2.371493 * k) + 0.37;
    let phase_y = p.z * (1.937151 * k) + p.x * (2.617389 * k) + 1.13;
    let phase_z = p.x * (1.531873 * k) + p.y * (2.839287 * k) + 2.09;
    let jitter = vec3f(sin(phase_x), sin(phase_y), sin(phase_z));
    return p + jitter * (voxel * VOXEL_WARP_AMPLITUDE);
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
// 体素线框调试视图与普查工具用它把环形存储槽还原为体积坐标。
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

fn cell_bucket(cell: u32) -> u32 {
    return cell % BUCKETS_PER_CELL;
}

// 心跳/帧号回绕：16 位模距离（直接相减会在约 18 分钟处把全场同时判为超龄）。
fn heartbeat_age(frame_index: u32, heartbeat: u32) -> u32 {
    return (frame_index - heartbeat) & 0xFFFFu;
}
