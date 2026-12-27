//! 格子系统 CPU 镜像：与 `shaders/common/gi/cell.wgsl` 同一组公式——体素尺寸、
//! 球判据、级联归属、体积坐标、存储槽、cell 线性化与 9-tap 几何平法线。宿主侧只做两件事：
//! 每帧算各级整数体素偏移（决定滚动是否触发）、给单元测试与 BRP 普查对账当参照。
//!
//! 两份实现必须逐式一致（同一取整语义、同一有符号正模）；改一处必须同步另一处。

use bevy::math::{IVec3, Mat4, Vec2, Vec3, Vec4};

use ash_render_core::core::math::octahedral;

/// 方向桶网格边长（16 桶）。
pub const BUCKET_RESOLUTION: u32 = 4;
/// 每个 cell 的桶数。
pub const BUCKETS_PER_CELL: u32 = BUCKET_RESOLUTION * BUCKET_RESOLUTION;
/// 级联数上限（GI UBO 的偏移数组长度，与 WGSL `MAX_CASCADES` 同值）。
pub const MAX_CASCADES: usize = 8;
/// 空 patch 哨兵（cell→patch 与 patch→cell 双向同值）。
pub const INVALID_PATCH: u32 = u32::MAX;
/// 9-tap 二阶 NDC 外推平法线相对连续性容差（与 `flat_normal_resolve.wgsl::FLAT_NORMAL_REL_TOL` 严格一致）。
pub const FLAT_NORMAL_REL_TOL: f32 = 0.005;
/// Gautron 位置准周期微扰振幅（与 `shaders/common/gi/cell.wgsl::VOXEL_WARP_AMPLITUDE` 严格一致）。
pub const VOXEL_WARP_AMPLITUDE: f32 = 0.01;
/// 半球主射线最小前进距离（与 `shaders/common/gi/sampling.wgsl::GI_RAY_TMIN` 严格一致）。
#[cfg(test)]
pub const GI_RAY_TMIN: f32 = 0.0005;
/// 级联偏移滚动对齐步长（1 个体素格，配合 `res/2 - 0.55` 球半径最大化有效近场体积）。
pub const SCROLL_VOXEL_STEP: i32 = 1;
/// 屏幕 RGBA16F 目标预曝光缩放与反缩放（与 `shaders/common/gi/cell.wgsl::GI_PRE_EXPOSURE` 严格一致）。
pub const GI_PRE_EXPOSURE: f32 = 0.01;
pub const GI_INV_PRE_EXPOSURE: f32 = 1.0 / GI_PRE_EXPOSURE;

/// Volume 规格：最细级体素边长、各级 res、级联数、patch 池容量。
/// `Size`（最粗级立方外沿）只从 [`Self::size`] 派生一处，不在别处再写常量。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceCacheConfig {
    /// 最细级体素边长（米）。
    pub voxel_min: f32,
    /// 每级每轴体素数（立方，Res³ 个体素 × 16 桶 × 级联数 = cell 总数）。
    pub res: u32,
    /// 级联数（1..=8）。
    pub cascades: u32,
    /// patch 池容量（2 的幂，且整除 2³²——环形取模前提）。
    pub capacity: u32,
}

impl SurfaceCacheConfig {
    /// 起步档：Res 32 / 4 级 / Size 128 m / 池 65536（与 Unity 默认体积同档）。
    pub const fn default() -> Self {
        Self {
            voxel_min: 0.5,
            res: 32,
            cascades: 4,
            capacity: 65_536,
        }
    }

    /// 由最粗级立方外沿（Size，米）反推最细级体素：`voxel_min = Size/(Res·2^(C−1))`。
    pub fn from_size(size: f32, res: u32, cascades: u32, capacity: u32) -> Self {
        let levels = 1u32 << cascades.saturating_sub(1).min(31);
        Self {
            voxel_min: size / (res as f32 * levels as f32),
            res,
            cascades,
            capacity,
        }
    }

    /// 最粗级立方外沿（米）= `voxel_min · res · 2^(C−1)`；起步档 0.5·32·8 = 128 m。
    pub fn size(&self) -> f32 {
        let levels = 1u64 << self.cascades.saturating_sub(1).min(63);
        self.voxel_min * self.res as f32 * levels as f32
    }

    /// cell 总数（含全部级联与桶，使用饱和乘法防超大配置溢出）。
    pub fn cell_count(&self) -> u64 {
        let r = u64::from(self.res);
        r.saturating_mul(r)
            .saturating_mul(r)
            .saturating_mul(u64::from(BUCKETS_PER_CELL))
            .saturating_mul(u64::from(self.cascades))
    }

    /// 规格自检：返回问题清单（空 = 通过）。BRP `gi_set` 与建表前共用。
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !(self.voxel_min.is_finite() && (0.05..=64.0).contains(&self.voxel_min)) {
            out.push("voxel_min 须为有限值且落在 0.05..=64.0".to_owned());
        }
        if !(8..=64).contains(&self.res) || !self.res.is_multiple_of(2) {
            out.push("res 须为 8..=64 内的偶数".to_owned());
        }
        if !(1..=MAX_CASCADES as u32).contains(&self.cascades) {
            out.push(format!("级联数须在 1..={MAX_CASCADES}"));
        }
        // 环形取模前提：容量为 2 的幂且受限于合理显存上限（1024..=262144）。
        if !(1024..=262_144).contains(&self.capacity) || !self.capacity.is_power_of_two() {
            out.push("池容量须为 2 的幂且落在 1024..=262144".to_owned());
        }
        out
    }
}

/// 有符号正模：WGSL 的 `%` 对负输入保留符号，存储槽要求落在 `[0, m)`。
pub fn pos_mod(a: i32, m: i32) -> i32 {
    let r = a % m;
    if r >= 0 {
        r
    } else {
        r + m
    }
}

/// 第 `cascade` 级体素边长 = `voxel_min · 2^cascade`。
pub fn voxel_size(voxel_min: f32, cascade: u32) -> f32 {
    voxel_min * (1u64 << cascade.min(63)) as f32
}

/// 辐射估计射线起点的毫米级法线抬升（与 `sampling.wgsl::gi_ray_origin_offset` 逐式一致）：
/// - 下限 `1 mm`、上限 `10 mm`，贴合 reverse-Z 深度精度同时防止穿透薄墙。
#[cfg(test)]
#[must_use]
pub fn gi_ray_origin_offset(voxel_min: f32, cam_dist: f32) -> f32 {
    (voxel_min * 0.002 + cam_dist * 0.0005).clamp(0.001, 0.01)
}

/// 紧凑低矮室内自动收缩最细体素的判定边界（单位：米）：
/// - `extents.y` 落在 `(0.5, 6.0)`（如 `zero_day` 3.43 m，排除极小测试体与 12.45 m 的 Sponza 大厅）；
/// - `diag <= 160.0`（排除平坦超大型户外地形误触发）。
const COMPACT_INDOOR_MIN_HEIGHT: f32 = 0.5;
const COMPACT_INDOOR_MAX_HEIGHT: f32 = 6.0;
const COMPACT_INDOOR_MAX_DIAG: f32 = 160.0;
const COMPACT_INDOOR_VOXEL_MIN: f32 = 0.25;

/// 按场景世界包围盒对角线自适应选择级联覆盖（保留 `voxel_min` 近场精度）：
/// - `<= 120 m`（如 Sponza）：4 级（128 m）
/// - `120..=260 m`：5 级（256 m）
/// - `> 260 m`（如 Emerald Square 等大型户外街区）：6 级（512 m）
#[must_use]
pub fn auto_config_for_diagonal(base: SurfaceCacheConfig, scene_diag: f32) -> SurfaceCacheConfig {
    let cascades = if scene_diag > 260.0 {
        6
    } else if scene_diag > 120.0 {
        5
    } else {
        4
    };
    SurfaceCacheConfig {
        cascades: cascades.min(MAX_CASCADES as u32),
        ..base
    }
}

/// 按场景世界包围盒三轴尺寸自适应选择最细体素与级联数（幂等，保留 `res`/`capacity`）：
/// - 保持各场景档位覆盖范围恒定，按 `32 / base.res` 等比细化 `voxel_min`（如 High `48`、Ultra `64`）；
/// - 紧凑低矮室内（`0.5 < extents.y < 6.0` 且 `diag <= 160 m`，如 `zero_day` `76.8×3.43×8.28 m`）：
///   基准体素收缩至 `0.25 m`（`res = 32`）并补 1 级级联（`5` 级仍覆盖 `128 m`）；
/// - 常规大厅与户外场景（如 Sponza `29.8×12.5×18.3 m`、Emerald Square `230×113×230 m`）：
///   基准体素保持 `0.5 m`（`res = 32`）与原对角线级联档位（4 级 128 m / 6 级 512 m）。
#[must_use]
pub fn auto_config_for_bounds(base: SurfaceCacheConfig, extents: Vec3) -> SurfaceCacheConfig {
    let scene_diag = if extents.is_finite() {
        extents.length()
    } else {
        0.0
    };
    let compact_indoor = extents.is_finite()
        && extents.y > COMPACT_INDOOR_MIN_HEIGHT
        && extents.y < COMPACT_INDOOR_MAX_HEIGHT
        && scene_diag <= COMPACT_INDOOR_MAX_DIAG;
    let default_cfg = SurfaceCacheConfig::default();
    let base_voxel = if compact_indoor {
        COMPACT_INDOOR_VOXEL_MIN
    } else {
        default_cfg.voxel_min
    };
    let res_scale = default_cfg.res as f32 / base.res.max(8) as f32;
    let voxel_min = (base_voxel * res_scale).clamp(0.05, 64.0);
    let base_cascades = auto_config_for_diagonal(base, scene_diag).cascades;
    let cascades = if compact_indoor {
        (base_cascades + 1).min(MAX_CASCADES as u32)
    } else {
        base_cascades
    };
    SurfaceCacheConfig {
        voxel_min,
        cascades,
        ..base
    }
}

/// 级联球判据半径：配合 1-体素对齐滚动步长（±0.5·v）与体素微扰（±0.01·v），留足 0.55 体素余量。
#[must_use]
pub fn cascade_radius(voxel: f32, res: u32) -> f32 {
    voxel * (res as f32 * 0.5 - 0.55).max(0.5)
}

/// 球判据：位置落在该级内 = 到 Volume 中心距离 < [`cascade_radius`]。
pub fn is_inside_cascade(center: Vec3, p: Vec3, voxel: f32, res: u32) -> bool {
    let radius = cascade_radius(voxel, res);
    (p - center).length_squared() < radius * radius
}

/// Gautron 仅依赖位置的准周期正弦微扰（±0.01·voxel）：与 `shaders/common/gi/cell.wgsl::voxel_warp_position` 同式。
#[must_use]
pub fn voxel_warp_position(p: Vec3, voxel: f32) -> Vec3 {
    let k = 1.0 / voxel.max(1e-4);
    let phase_x = p.y * (1.713_917 * k) + p.z * (2.371_493 * k) + 0.37;
    let phase_y = p.z * (1.937_151 * k) + p.x * (2.617_389 * k) + 1.13;
    let phase_z = p.x * (1.531_873 * k) + p.y * (2.839_287 * k) + 2.09;
    let jitter = Vec3::new(
        bevy::math::ops::sin(phase_x),
        bevy::math::ops::sin(phase_y),
        bevy::math::ops::sin(phase_z),
    );
    p + jitter * (voxel * VOXEL_WARP_AMPLITUDE)
}

/// 从最细级起找第一个满足球判据的级联；都不满足返回 None。
pub fn resolve_cascade(
    center: Vec3,
    p: Vec3,
    voxel_min: f32,
    res: u32,
    cascades: u32,
) -> Option<u32> {
    (0..cascades).find(|&i| is_inside_cascade(center, p, voxel_size(voxel_min, i), res))
}

/// 世界位置 → 体积坐标（clamp 到 `[0, res)`）：`pv = int(p/v − offset + res/2)`。
pub fn volume_position(p: Vec3, voxel: f32, offset: IVec3, res: i32) -> IVec3 {
    let v = (p / voxel).floor().as_ivec3() - offset + IVec3::splat(res / 2);
    v.clamp(IVec3::ZERO, IVec3::splat(res - 1))
}

/// 体积坐标 → 存储槽：`storage = (pv + offset) mod res`。代进去 offset 会消掉
///（`storage = (floor(p/v) + res/2) mod res`）——世界体素到存储槽的映射与相机无关。
pub fn volume_to_storage(pv: IVec3, offset: IVec3, res: i32) -> IVec3 {
    IVec3::new(
        pos_mod(pv.x + offset.x, res),
        pos_mod(pv.y + offset.y, res),
        pos_mod(pv.z + offset.z, res),
    )
}

/// 存储槽 + 当前偏移 → 该槽代表的体积坐标：`pv = (storage − offset) mod res`。
pub fn storage_to_volume(storage: IVec3, offset: IVec3, res: i32) -> IVec3 {
    IVec3::new(
        pos_mod(storage.x - offset.x, res),
        pos_mod(storage.y - offset.y, res),
        pos_mod(storage.z - offset.z, res),
    )
}

/// 体积坐标在体积空间里的世界位置（体素中心对齐）：`(pv − res/2 + 0.5 + offset)·v`。
pub fn volume_world_center(pv: IVec3, offset: IVec3, voxel: f32, res: i32) -> Vec3 {
    (pv.as_vec3() - Vec3::splat(res as f32 * 0.5) + Vec3::splat(0.5) + offset.as_vec3()) * voxel
}

/// cell 线性化：`cascadeBase + 16·(x·res² + y·res + z) + bucket`。
pub fn cell_index(cascade: u32, storage: IVec3, bucket: u32, res: u32) -> u32 {
    let plane = (storage.x as u32) * res * res + (storage.y as u32) * res + (storage.z as u32);
    cascade * (res * res * res * BUCKETS_PER_CELL) + BUCKETS_PER_CELL * plane + bucket
}

/// cell → 级联。
pub fn cell_cascade(cell: u32, res: u32) -> u32 {
    cell / (res * res * res * BUCKETS_PER_CELL)
}

/// cell → 存储槽（xyz）。
pub fn cell_storage(cell: u32, res: u32) -> IVec3 {
    let plane = (cell % (res * res * res * BUCKETS_PER_CELL)) / BUCKETS_PER_CELL;
    IVec3::new(
        (plane / (res * res)) as i32,
        ((plane / res) % res) as i32,
        (plane % res) as i32,
    )
}

/// cell → 方向桶。
pub fn cell_bucket(cell: u32) -> u32 {
    cell % BUCKETS_PER_CELL
}

/// 方向 → 桶号（复用 octahedral 的 4×4 映射，不另写）。
pub fn direction_bucket(normal: [f32; 3]) -> u32 {
    octahedral::direction_to_bucket(normal, BUCKET_RESOLUTION)
}

/// 与 `shaders/common/core/math.wgsl::world_from_depth` 同式的 reverse-Z 深度反投影。
pub(crate) fn world_from_depth(uv: Vec2, depth: f32, inv_view_proj: Mat4) -> Vec3 {
    let world = inv_view_proj * Vec4::new(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    world.truncate() / world.w
}

/// 单侧二阶 NDC 外推误差：与 `flat_normal_resolve.wgsl::side_extrap_error` 逐式一致。
fn side_extrap_error(d_c: f32, d1: f32, d2: f32) -> f32 {
    if d1 <= 0.0 {
        return 1e30;
    }
    let e1 = (d1 - d_c).abs() + 1e-4 * d_c;
    if d2 > 0.0 {
        return (2.0 * d1 - d2 - d_c).abs().min(e1);
    }
    e1
}

/// 9-tap 二阶 NDC 外推几何平法线 CPU 镜像（与 `flat_normal_resolve.wgsl` 逐式一致）。
///
/// `depth` 顺序为 `[c, l1, l2, r1, r2, u1, u2, d1, d2]`（越界或天空传 `0.0`）；
/// 1px 孤立细丝、高浮雕断层或退化叉积返回零向量（调用方按需回退着色法线）。
pub(crate) fn flat_normal(
    uv: Vec2,
    texel: Vec2,
    depth: [f32; 9],
    inv_view_proj: Mat4,
    camera_pos: Vec3,
) -> Vec3 {
    let [d_c, d_l1, d_l2, d_r1, d_r2, d_u1, d_u2, d_d1, d_d2] = depth;
    if d_c <= 0.0 {
        return Vec3::ZERO;
    }
    let err_l = side_extrap_error(d_c, d_l1, d_l2);
    let err_r = side_extrap_error(d_c, d_r1, d_r2);
    let err_u = side_extrap_error(d_c, d_u1, d_u2);
    let err_d = side_extrap_error(d_c, d_d1, d_d2);

    let choose_r = err_r < err_l;
    let (h_d1, h_err) = if choose_r { (d_r1, err_r) } else { (d_l1, err_l) };
    let choose_d = err_d < err_u;
    let (v_d1, v_err) = if choose_d { (d_d1, err_d) } else { (d_u1, err_u) };

    let tol = (d_c * FLAT_NORMAL_REL_TOL).max(1e-7);
    if !(h_d1 > 0.0 && h_err <= tol && v_d1 > 0.0 && v_err <= tol) {
        return Vec3::ZERO;
    }

    let p = world_from_depth(uv, d_c, inv_view_proj);
    let p_h = world_from_depth(
        uv + Vec2::new(if choose_r { texel.x } else { -texel.x }, 0.0),
        h_d1,
        inv_view_proj,
    );
    let p_v = world_from_depth(
        uv + Vec2::new(0.0, if choose_d { texel.y } else { -texel.y }),
        v_d1,
        inv_view_proj,
    );
    let t = if choose_r { p_h - p } else { p - p_h };
    let b = if choose_d { p_v - p } else { p - p_v };
    let cross = t.cross(b);
    if cross.length_squared() < 1e-24 {
        return Vec3::ZERO;
    }
    let n = cross.normalize();
    if n.dot(camera_pos - p) < 0.0 {
        -n
    } else {
        n
    }
}

/// 播种与屏幕 gather 共用的 1/4 网格口径：本帧在 4×4 块内被播种的子像素（列, 行）。
///
/// WGSL 同式见 `shaders/common/gi/lookup.wgsl` 的 `seed_subsample`：
/// `sub = (frame·7) mod 16`，列 = `sub % 4`、行 = `sub / 4`。7 与 16 互质 → 16 帧走遍
/// 整块且是双射（不是来回两点）。改动必须两边同步，否则 gather 的命中率读数不可信。
#[cfg(test)]
pub(crate) fn seed_subsample(frame_index: u32) -> (u32, u32) {
    let sub = frame_index.wrapping_mul(7) % 16;
    (sub % 4, sub / 4)
}

/// 1/4 像素 + 块内偏移 → 全分辨率像素（与 `patch_alloc.wgsl` 的
/// `full = low*4 + sub%4 / sub/4` 同式；两轴各自线性放大）。
#[cfg(test)]
pub(crate) fn low_to_full(low: (u32, u32), sub: (u32, u32)) -> (u32, u32) {
    (low.0 * 4 + sub.0, low.1 * 4 + sub.1)
}

/// gather 的 3 个块内样本点：本帧播种点、它的对角、块心 `(1, 1)`。
///
/// 三点都落在同一个 4×4 块内。块心取四个中心像素的左上那个，
/// 与 `low_to_full` 的整数算术一致。
#[cfg(test)]
pub(crate) fn gather_sample_offsets(frame_index: u32) -> [(u32, u32); 3] {
    let (sx, sy) = seed_subsample(frame_index);
    [(sx, sy), (3 - sx, 3 - sy), (1, 1)]
}

/// 高空鸟瞰与壳外视角连续焦点保护：
/// - 常规机位（相机在包围盒内，或距包围盒最近点 `<= 0.55 · outer_r`）原样返回 `camera_pos`；
/// - 在 `[0.55 · outer_r, 0.95 · outer_r]` 区间按三次平滑插值连续收回至包围盒中心沿相机方向
///   `0.35 · outer_r` 处，消除越界阶跃跳变同时防止高空视角把场景甩出最粗级联球。
#[must_use]
pub fn resolve_volume_focus(
    camera_pos: Vec3,
    scene_aabb: Option<(Vec3, Vec3)>,
    config: &SurfaceCacheConfig,
) -> Vec3 {
    let Some((bmin, bmax)) = scene_aabb else {
        return camera_pos;
    };
    if !camera_pos.is_finite()
        || !bmin.is_finite()
        || !bmax.is_finite()
        || !bmin.cmple(bmax).all()
    {
        return camera_pos;
    }
    let outer_cascade = config.cascades.saturating_sub(1);
    let outer_voxel = voxel_size(config.voxel_min, outer_cascade);
    let outer_r = cascade_radius(outer_voxel, config.res);
    if !(outer_r.is_finite() && outer_r > 0.0) {
        return camera_pos;
    }
    let clamped = camera_pos.clamp(bmin, bmax);
    let dist_to_box = (camera_pos - clamped).length();
    let inner_thresh = outer_r * 0.55;
    if dist_to_box <= inner_thresh {
        return camera_pos;
    }
    let box_center = (bmin + bmax) * 0.5;
    let to_cam = camera_pos - box_center;
    let len = to_cam.length();
    let far_target = if len <= 1e-4 {
        box_center
    } else {
        box_center + (to_cam / len) * (outer_r * 0.35)
    };
    let outer_thresh = outer_r * 0.95;
    let t = ((dist_to_box - inner_thresh) / (outer_thresh - inner_thresh).max(1e-4)).clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    camera_pos.lerp(far_target, smooth)
}

/// 各级整数体素偏移：按 1 个体素步长对齐（`floor(focus / v + 0.5)`），
/// 最大化近场有效球体积并保持世界对齐环形瓦片不变式。
pub fn cascade_offsets(focus: Vec3, config: &SurfaceCacheConfig) -> [IVec3; MAX_CASCADES] {
    let mut out = [IVec3::ZERO; MAX_CASCADES];
    let step_f = SCROLL_VOXEL_STEP as f32;
    for (i, slot) in out.iter_mut().enumerate() {
        if i as u32 >= config.cascades {
            break;
        }
        let step_world = voxel_size(config.voxel_min, i as u32) * step_f;
        *slot = (focus / step_world + Vec3::splat(0.5)).floor().as_ivec3() * SCROLL_VOXEL_STEP;
    }
    out
}

#[cfg(test)]
#[path = "volume_tests.rs"]
mod tests;
