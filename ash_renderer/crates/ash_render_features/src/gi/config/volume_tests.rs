//! 格子系统 CPU 镜像与跨端契约单元测试（从 `volume.rs` 分离保持单文件精炼）。

use super::*;

const CONFIG: SurfaceCacheConfig = SurfaceCacheConfig::default();

#[test]
fn depth_reconstruction_uses_vulkan_uv_y_and_faces_camera() {
    let p = world_from_depth(Vec2::new(0.25, 0.75), 0.4, Mat4::IDENTITY);
    assert!((p - Vec3::new(-0.5, -0.5, 0.4)).length() < 1e-6);
    let n = flat_normal(
        Vec2::splat(0.5),
        Vec2::splat(0.05),
        [0.4; 9],
        Mat4::IDENTITY,
        Vec3::Z,
    );
    assert!((n - Vec3::Z).length() < 1e-6);
    let n = flat_normal(
        Vec2::splat(0.5),
        Vec2::splat(0.05),
        [0.4; 9],
        Mat4::IDENTITY,
        -Vec3::Z,
    );
    assert!((n + Vec3::Z).length() < 1e-6);
}

#[test]
fn nine_tap_flat_normal_handles_grazing_silhouette_two_px_and_thin_wire() {
    let uv = Vec2::splat(0.5);
    let texel = Vec2::splat(0.05);

    // 1. 轮廓边：左侧是天空（0.0），右侧共面（0.4, 0.4），单边择优仍精确重建 +Z。
    let silhouette = [0.4, 0.0, 0.0, 0.4, 0.4, 0.4, 0.4, 0.4, 0.4];
    let n_sil = flat_normal(uv, texel, silhouette, Mat4::IDENTITY, Vec3::Z);
    assert!((n_sil - Vec3::Z).length() < 1e-6);

    // 2. 极掠射斜墙（每像素深度斜率 10% >> 0.5%）：二阶外推 2*d1 - d2 - d_c == 0 严格连续，不退回零。
    let grazing = [0.4, 0.0, 0.0, 0.44, 0.48, 0.4, 0.4, 0.4, 0.4];
    let n_graze = flat_normal(uv, texel, grazing, Mat4::IDENTITY, Vec3::Z);
    assert!(n_graze.length() > 0.99 && n_graze.z > 0.0);

    // 3. 2px 窄饰条（右侧 d_r1 共面、d_r2 跌落远背景 0.02；左侧为略深 10% 的背墙 0.045）：
    // 带偏置一阶差 min(e2, e1) 选中右侧共面 d_r1，拒绝跨左侧深度断层。
    let two_px = [0.05, 0.045, 0.045, 0.05, 0.02, 0.05, 0.05, 0.05, 0.05];
    let n_2px = flat_normal(uv, texel, two_px, Mat4::IDENTITY, Vec3::Z);
    assert!((n_2px - Vec3::Z).length() < 1e-6);

    // 4. 1px 孤立细丝/高浮雕尖脊（左右均跨 10% 深度断层落在平坦背景上）：两测均 > 0.5% 容差，返零交着色法线回退。
    let thin_wire = [0.0054, 0.0045, 0.0045, 0.0045, 0.0045, 0.0054, 0.0054, 0.0054, 0.0054];
    assert_eq!(
        flat_normal(uv, texel, thin_wire, Mat4::IDENTITY, Vec3::Z),
        Vec3::ZERO
    );

    // 5. 退化矩阵返零。
    let collapsed = Mat4::from_scale(Vec3::new(0.0, 1.0, 1.0));
    assert_eq!(
        flat_normal(uv, texel, [0.4; 9], collapsed, Vec3::Z),
        Vec3::ZERO
    );
}

#[test]
fn pos_mod_is_positive_for_negative_inputs() {
    assert_eq!(pos_mod(-1, 32), 31);
    assert_eq!(pos_mod(-33, 32), 31);
    assert_eq!(pos_mod(0, 32), 0);
    assert_eq!(pos_mod(31, 32), 31);
    assert_eq!(pos_mod(32, 32), 0);
    for a in -100..100 {
        let r = pos_mod(a, 32);
        assert!((0..32).contains(&r), "pos_mod({a}) = {r}");
    }
}

#[test]
fn config_size_and_cell_count() {
    assert!((CONFIG.size() - 128.0).abs() < 1e-6);
    let derived = SurfaceCacheConfig::from_size(128.0, 32, 4, 65_536);
    assert!((derived.voxel_min - 0.5).abs() < 1e-6);
    assert_eq!(CONFIG.cell_count(), 2_097_152);
    assert!(CONFIG.problems().is_empty());
    assert!(!SurfaceCacheConfig {
        capacity: 65_535,
        ..CONFIG
    }
    .problems()
    .is_empty());
    // 规格上下界与偶数 res 守卫：防越界配置引起显存溢出或奇 res 半体素不对称。
    assert!(!SurfaceCacheConfig { res: 4, ..CONFIG }.problems().is_empty());
    assert!(!SurfaceCacheConfig { res: 33, ..CONFIG }.problems().is_empty());
    assert!(SurfaceCacheConfig { res: 48, ..CONFIG }.problems().is_empty());
    assert!(!SurfaceCacheConfig { res: 128, ..CONFIG }.problems().is_empty());
    assert!(!SurfaceCacheConfig {
        capacity: 512,
        ..CONFIG
    }
    .problems()
    .is_empty());
    assert!(!SurfaceCacheConfig {
        capacity: 524_288,
        ..CONFIG
    }
    .problems()
    .is_empty());
    assert!(!SurfaceCacheConfig {
        voxel_min: 0.01,
        ..CONFIG
    }
    .problems()
    .is_empty());
    // 倒置 AABB 不得触发 clamp panic，直接回退相机位置。
    let cam = Vec3::new(1.0, 2.0, 3.0);
    assert_eq!(
        resolve_volume_focus(cam, Some((Vec3::splat(10.0), Vec3::splat(-10.0))), &CONFIG),
        cam
    );
}

#[test]
fn walkthrough_sample_matches_contract() {
    let focus = Vec3::new(10.3, 1.7, -4.2);
    let p = Vec3::new(10.6, 1.7, -4.0);
    let n = Vec3::Y;
    let offsets = cascade_offsets(focus, &CONFIG);
    assert_eq!(offsets[0], IVec3::new(21, 3, -8));
    let cascade = resolve_cascade(focus, p, CONFIG.voxel_min, CONFIG.res, CONFIG.cascades)
        .expect("样本在第一级球内");
    assert_eq!(cascade, 0);
    let voxel = voxel_size(CONFIG.voxel_min, cascade);
    let pv = volume_position(
        voxel_warp_position(p, voxel),
        voxel,
        offsets[0],
        CONFIG.res as i32,
    );
    assert!((0..CONFIG.res as i32).contains(&pv.x));
    assert!((0..CONFIG.res as i32).contains(&pv.y));
    assert!((0..CONFIG.res as i32).contains(&pv.z));
    let bucket = direction_bucket(n.to_array());
    assert_eq!(bucket, 11);
    let storage = volume_to_storage(pv, offsets[0], CONFIG.res as i32);
    assert_eq!(cell_bucket(cell_index(cascade, storage, bucket, CONFIG.res)), 11);
}

#[test]
fn flat_normal_tol_and_auto_volume_match_contracts() {
    let cell_wgsl = include_str!("../../../../../shaders/common/gi/cell.wgsl");
    let fn_wgsl = include_str!("../../../../../shaders/scene/gi/screen/flat_normal_resolve.wgsl");
    let math_wgsl = include_str!("../../../../../shaders/common/core/math.wgsl");
    assert!(fn_wgsl.contains("const FLAT_NORMAL_REL_TOL: f32 = 0.005;"));
    assert!(!cell_wgsl.contains("fn flat_normal("));
    assert!(cell_wgsl.contains("const VOXEL_WARP_AMPLITUDE: f32 = 0.01;"));
    assert!(!cell_wgsl.contains("VOXEL_WARP_SCALE"));
    assert!(math_wgsl.contains("const GI_PRE_EXPOSURE: f32 = 0.01;"));
    assert!(math_wgsl.contains("const GI_INV_PRE_EXPOSURE: f32 = 100.0;"));
    assert!((GI_PRE_EXPOSURE * GI_INV_PRE_EXPOSURE - 1.0).abs() < 1e-6);
    assert_eq!(auto_config_for_diagonal(CONFIG, 45.0).cascades, 4);
    assert_eq!(auto_config_for_diagonal(CONFIG, 180.0).cascades, 5);
    assert_eq!(auto_config_for_diagonal(CONFIG, 380.0).cascades, 6);
    assert!((auto_config_for_diagonal(CONFIG, 380.0).size() - 512.0).abs() < 1e-4);
}

#[test]
fn auto_config_for_bounds_adapts_compact_indoor_and_preserves_outdoor_halls() {
    // Sponza（29.77 × 12.45 × 18.31 m）：保持 0.5 m / 4 级 / 128 m。
    let sponza = auto_config_for_bounds(CONFIG, Vec3::new(29.77, 12.45, 18.31));
    assert_eq!(sponza.voxel_min, 0.5);
    assert_eq!(sponza.cascades, 4);
    assert!((sponza.size() - 128.0).abs() < 1e-4);

    // Emerald Square（230.14 × 113.18 × 230.17 m）：保持 0.5 m / 6 级 / 512 m。
    let emerald = auto_config_for_bounds(CONFIG, Vec3::new(230.14, 113.18, 230.17));
    assert_eq!(emerald.voxel_min, 0.5);
    assert_eq!(emerald.cascades, 6);
    assert!((emerald.size() - 512.0).abs() < 1e-4);

    // zero_day（76.80 × 3.43 × 8.28 m）：自动收缩至 0.25 m / 5 级，总覆盖仍保持 128 m。
    let zero_day_ext = Vec3::new(76.80, 3.43, 8.28);
    let zero_day = auto_config_for_bounds(CONFIG, zero_day_ext);
    assert_eq!(zero_day.voxel_min, 0.25);
    assert_eq!(zero_day.cascades, 5);
    assert!((zero_day.size() - 128.0).abs() < 1e-4);
    // 幂等性：以已切好的配置再算一次不得抖动，且切回 Sponza 能恢复 0.5 m / 4 级。
    assert_eq!(auto_config_for_bounds(zero_day, zero_day_ext), zero_day);
    assert_eq!(
        auto_config_for_bounds(zero_day, Vec3::new(29.77, 12.45, 18.31)),
        sponza
    );

    // 极小测试体（y <= 0.5 m）与宽阔平坦户外地形（diag > 160 m）不误触发收缩。
    let tiny = auto_config_for_bounds(CONFIG, Vec3::splat(0.4));
    assert_eq!((tiny.voxel_min, tiny.cascades), (0.5, 4));
    let flat_outdoor = auto_config_for_bounds(CONFIG, Vec3::new(300.0, 4.0, 300.0));
    assert_eq!((flat_outdoor.voxel_min, flat_outdoor.cascades), (0.5, 6));

    // 较长低矮室内走廊（120 < diag <= 160 m）：0.25 m / 6 级 / 256 m。
    let long_corridor = auto_config_for_bounds(CONFIG, Vec3::new(130.0, 3.5, 10.0));
    assert_eq!((long_corridor.voxel_min, long_corridor.cascades), (0.25, 6));
    assert!((long_corridor.size() - 256.0).abs() < 1e-4);

    // High（res=48）与 Ultra（res=64）保持场景覆盖不变，等比细化最细体素。
    let high_base = SurfaceCacheConfig { res: 48, ..CONFIG };
    let high_sponza = auto_config_for_bounds(high_base, Vec3::new(29.77, 12.45, 18.31));
    assert_eq!(high_sponza.res, 48);
    assert!((high_sponza.size() - 128.0).abs() < 1e-3);
    assert!((high_sponza.voxel_min - (0.5 * 32.0 / 48.0)).abs() < 1e-5);
    let ultra_base = SurfaceCacheConfig { res: 64, ..CONFIG };
    let ultra_zd = auto_config_for_bounds(ultra_base, zero_day_ext);
    assert_eq!(ultra_zd.res, 64);
    assert_eq!(ultra_zd.cascades, 5);
    assert!((ultra_zd.size() - 128.0).abs() < 1e-3);
    assert!((ultra_zd.voxel_min - 0.125).abs() < 1e-5);

    // 非有限包围盒安全回退默认档。
    let nan_cfg = auto_config_for_bounds(CONFIG, Vec3::new(f32::NAN, 3.0, 8.0));
    assert_eq!((nan_cfg.voxel_min, nan_cfg.cascades), (0.5, 4));
}

#[test]
fn storage_is_world_aligned() {
    let res = CONFIG.res as i32;
    let p = Vec3::new(3.2, 1.6, -7.9);
    let mut seen = None;
    for shift in [
        Vec3::ZERO,
        Vec3::new(0.4, 0.0, 0.0),
        Vec3::new(-0.45, 0.3, 0.2),
    ] {
        let focus = Vec3::new(1.0, 1.0, 1.0) + shift;
        let offsets = cascade_offsets(focus, &CONFIG);
        let voxel = voxel_size(CONFIG.voxel_min, 0);
        let pv = volume_position(p, voxel, offsets[0], res);
        let storage = volume_to_storage(pv, offsets[0], res);
        if let Some(prev) = seen {
            assert_eq!(storage, prev, "同一世界体素的存储槽随相机变了");
        }
        seen = Some(storage);
    }
}

#[test]
fn cell_index_round_trips() {
    let res = CONFIG.res;
    for cascade in 0..CONFIG.cascades {
        for storage in [
            IVec3::new(0, 0, 0),
            IVec3::new(31, 31, 31),
            IVec3::new(5, 19, 8),
            IVec3::new(31, 0, 17),
        ] {
            for bucket in 0..BUCKETS_PER_CELL {
                let cell = cell_index(cascade, storage, bucket, res);
                assert_eq!(cell_cascade(cell, res), cascade);
                assert_eq!(cell_storage(cell, res), storage);
                assert_eq!(cell_bucket(cell), bucket);
            }
        }
    }
    assert!(cell_index(CONFIG.cascades, IVec3::ZERO, 0, res) >= CONFIG.cell_count() as u32);
}

#[test]
fn bucket_centers_round_trip() {
    for bucket in 0..BUCKETS_PER_CELL {
        let dir = octahedral::bucket_to_direction(bucket, BUCKET_RESOLUTION);
        assert_eq!(
            direction_bucket(dir),
            bucket,
            "桶 {bucket} 中心 {dir:?} 落回了别的桶"
        );
    }
}

#[test]
fn cascade_offsets_quantize_and_move_by_scroll_step() {
    let mut prev = cascade_offsets(Vec3::ZERO, &CONFIG);
    let mut focus = Vec3::ZERO;
    for _ in 0..32 {
        focus.x += 0.4;
        let now = cascade_offsets(focus, &CONFIG);
        for i in 0..CONFIG.cascades as usize {
            let delta = now[i] - prev[i];
            assert!(
                delta.x.abs() <= SCROLL_VOXEL_STEP
                    && delta.y.abs() <= SCROLL_VOXEL_STEP
                    && delta.z.abs() <= SCROLL_VOXEL_STEP,
                "级 {i} 的偏移一步跳了 {delta:?}"
            );
            assert!(delta.x >= 0, "正向移动时偏移倒退: {delta:?}");
        }
        prev = now;
    }
}

#[test]
fn inside_samples_map_inside_volume() {
    let center = Vec3::new(4.0, 2.0, -3.0);
    let offsets = cascade_offsets(center, &CONFIG);
    let res = CONFIG.res as i32;
    for i in 0..64 {
        let angle = i as f32 * 0.7;
        let radius = cascade_radius(CONFIG.voxel_min, CONFIG.res) - 0.1;
        let p = center
            + Vec3::new(
                radius * bevy::math::ops::cos(angle),
                0.3,
                radius * bevy::math::ops::sin(angle),
            );
        let cascade = resolve_cascade(center, p, CONFIG.voxel_min, CONFIG.res, CONFIG.cascades);
        assert!(cascade.is_some());
        let voxel = voxel_size(CONFIG.voxel_min, cascade.unwrap());
        let pv = volume_position(
            voxel_warp_position(p, voxel),
            voxel,
            offsets[cascade.unwrap() as usize],
            res,
        );
        assert!(
            (0..res).contains(&pv.x) && (0..res).contains(&pv.y) && (0..res).contains(&pv.z)
        );
    }
}

#[test]
fn seed_subsample_walks_whole_block_once() {
    let mut seen = std::collections::BTreeSet::new();
    for frame in 0..16u32 {
        let (sx, sy) = seed_subsample(frame);
        assert!(sx < 4 && sy < 4, "frame={frame} sub=({sx},{sy}) 越出 4×4 块");
        seen.insert((sx, sy));
    }
    assert_eq!(seen.len(), 16, "16 帧应覆盖整块 16 个子像素");
    assert_eq!(seed_subsample(16), seed_subsample(0));
    assert_eq!(seed_subsample(17), seed_subsample(1));
}

#[test]
fn low_to_full_matches_seeding_formula() {
    for frame in [0u32, 1, 3, 7, 15, 31, 1234] {
        let sub_index = (frame.wrapping_mul(7)) % 16;
        for low in [(0u32, 0u32), (1, 2), (479, 269), (10_000, 3)] {
            let expected = (low.0 * 4 + sub_index % 4, low.1 * 4 + sub_index / 4);
            let actual = low_to_full(low, seed_subsample(frame));
            assert_eq!(actual, expected, "frame={frame} low={low:?}");
        }
    }
}

#[test]
fn gather_samples_stay_inside_block() {
    for frame in 0..20u32 {
        let (sx, sy) = seed_subsample(frame);
        let points = gather_sample_offsets(frame);
        assert_eq!(points[0], (sx, sy), "第一个样本必须与播种同格");
        assert_eq!(points[1], (3 - sx, 3 - sy), "第二个样本是对角");
        assert_eq!(points[2], (1, 1), "块心固定 (1,1)");
        for (px, py) in points {
            assert!(px < 4 && py < 4, "frame={frame} 样本 ({px},{py}) 越出 4×4 块");
        }
    }
}

#[test]
fn ray_origin_offset_tmin_and_gautron_warp_are_thin_wall_safe() {
    // 0.25 m 紧凑室内（Zero Day）：起跳抬升严格在 [1 mm, 10 mm]，薄墙安全不漏光
    let zd_near = gi_ray_origin_offset(0.25, 2.0);
    let zd_mid = gi_ray_origin_offset(0.25, 10.0);
    let zd_far = gi_ray_origin_offset(0.25, 100.0);
    assert!((zd_near - 0.0015).abs() < 1e-6);
    assert!((zd_mid - 0.0055).abs() < 1e-6);
    assert!((zd_far - 0.01).abs() < 1e-6);

    // 0.5 m 常规场景：近距 1 mm ~ 10 mm 单调递增且硬顶 10 mm
    let em_near = gi_ray_origin_offset(0.5, 0.0);
    let em_mid = gi_ray_origin_offset(0.5, 10.0);
    let em_far = gi_ray_origin_offset(0.5, 40.0);
    assert!((em_near - 0.001).abs() < 1e-6);
    assert!((em_mid - 0.006).abs() < 1e-6);
    assert!((em_far - 0.01).abs() < 1e-6);

    // 半球主射线最小前进距离固定 0.5 mm，与 WGSL 常量严格一致
    assert!((GI_RAY_TMIN - 0.0005).abs() < 1e-7);
    let sampling_wgsl = include_str!("../../../../../shaders/common/gi/sampling.wgsl");
    assert!(sampling_wgsl.contains("const GI_RAY_TMIN: f32 = 0.0005;"));

    // Gautron 位置微扰：每轴偏移严格落在 ±0.01·voxel，且对整数网格墙面打破重合
    for voxel in [0.25f32, 0.5, 2.0] {
        let limit = voxel * VOXEL_WARP_AMPLITUDE + 1e-6;
        let mut nonzero = 0u32;
        for i in 0..32 {
            let p = Vec3::new(1.0, i as f32 * 0.37, -(i as f32) * 0.53);
            let delta = voxel_warp_position(p, voxel) - p;
            assert!(
                delta.x.abs() <= limit && delta.y.abs() <= limit && delta.z.abs() <= limit,
                "voxel={voxel} delta={delta:?} 超出 ±0.01·voxel"
            );
            if delta.x.abs() > 1e-5 {
                nonzero += 1;
            }
        }
        assert!(nonzero >= 28, "整数坐标墙面应被准周期波有效错开");
    }
}

#[test]
fn resolve_volume_focus_preserves_normal_cameras_and_clamps_high_altitude_views() {
    // 1. Emerald 6 级（512 m，outer_r = 16 * 15.45 = 247.2 m）
    let emerald_cfg = SurfaceCacheConfig {
        voxel_min: 0.5,
        res: 32,
        cascades: 6,
        capacity: 65_536,
    };
    let emerald_aabb = (Vec3::new(-115.0, 0.0, -115.0), Vec3::new(115.0, 113.0, 115.0));

    // 无包围盒时原样返回
    let aerial_cam = Vec3::new(260.0, 290.0, 220.0);
    assert_eq!(resolve_volume_focus(aerial_cam, None, &emerald_cfg), aerial_cam);

    // 盒内街区机位与近盒外机位原样返回
    let street_cam = Vec3::new(12.0, 2.0, -18.0);
    assert_eq!(
        resolve_volume_focus(street_cam, Some(emerald_aabb), &emerald_cfg),
        street_cam
    );
    let near_outside = Vec3::new(0.0, 180.0, 0.0);
    assert_eq!(
        resolve_volume_focus(near_outside, Some(emerald_aabb), &emerald_cfg),
        near_outside
    );

    // 420 m 鸟瞰机位应收回至盒心沿相机方向 0.35·outer_r 处，使场景中心完整落在最粗级联球内
    let clamped_focus = resolve_volume_focus(aerial_cam, Some(emerald_aabb), &emerald_cfg);
    let outer_voxel = voxel_size(emerald_cfg.voxel_min, emerald_cfg.cascades - 1);
    let outer_r = cascade_radius(outer_voxel, emerald_cfg.res);
    let center = (emerald_aabb.0 + emerald_aabb.1) * 0.5;
    assert!(((clamped_focus - center).length() - outer_r * 0.35).abs() < 1e-3);
    assert!(
        is_inside_cascade(clamped_focus, center, outer_voxel, emerald_cfg.res),
        "收回后的鸟瞰焦点必须让场景中心重回最粗级联球内"
    );

    // 2. Zero Day 5 级（voxel_min = 0.25，outer_r = 4 * 15.45 = 61.8 m）外壳 116 m 机位
    let zd_cfg = SurfaceCacheConfig {
        voxel_min: 0.25,
        res: 32,
        cascades: 5,
        capacity: 65_536,
    };
    let zd_aabb = (Vec3::new(-38.0, 0.0, -4.0), Vec3::new(38.0, 3.5, 4.0));
    let shell_cam = Vec3::new(0.0, 40.0, 110.0);
    let zd_focus = resolve_volume_focus(shell_cam, Some(zd_aabb), &zd_cfg);
    let zd_outer_voxel = voxel_size(zd_cfg.voxel_min, zd_cfg.cascades - 1);
    let zd_center = (zd_aabb.0 + zd_aabb.1) * 0.5;
    assert!(is_inside_cascade(zd_focus, zd_center, zd_outer_voxel, zd_cfg.res));

    // 3. C0 连续性扫频：相机沿射线从包围盒内逐步拉远至 2·outer_r，每步 0.5 m 不得出现阶跃跳变。
    let mut prev_focus = resolve_volume_focus(center, Some(emerald_aabb), &emerald_cfg);
    let dir = Vec3::new(1.0, 1.2, 0.8).normalize();
    for step in 1..=900 {
        let cam = center + dir * (step as f32 * 0.5);
        let cur = resolve_volume_focus(cam, Some(emerald_aabb), &emerald_cfg);
        let jump = (cur - prev_focus).length();
        assert!(
            jump <= 4.0,
            "step={step} cam={cam:?} focus 跳变 {jump:.2} m 破坏 C0 连续性"
        );
        prev_focus = cur;
    }
}

#[test]
fn cascade_transition_seeding_covers_both_sides_for_all_16_subpixels() {
    let alloc_wgsl = include_str!("../../../../../shaders/scene/gi/cache/patch_alloc.wgsl");
    assert!(!alloc_wgsl.contains("(push.frame_index & 1u) == 1u"));
    assert!(alloc_wgsl.contains("let cycle = (push.frame_index >> 4u) & 255u;"));

    let ign_noise = |px: f32, py: f32| -> f32 {
        let d = (px * 0.06711056 + py * 0.00583715).fract();
        (52.982_918 * d).fract()
    };
    let gi_ign = |lx: u32, ly: u32, frame: u32| -> f32 {
        let shift = (frame & 63) as f32 * 5.588238;
        ign_noise(lx as f32 + shift, ly as f32 + shift * 0.618034)
    };

    // 验证过渡带中点（t = 0.5）在任意低分坐标下，全部 16 个子像素（含奇数列 (1,1)）在 16 轮内
    // 均能稳定命中细/粗双侧级联且比例逼近 t。
    for low in [(0u32, 0u32), (17, 29), (123, 88)] {
        let mut fine_hits = [0u32; 16];
        let mut coarse_hits = [0u32; 16];
        for frame in 0u32..256 {
            let (sx, sy) = seed_subsample(frame);
            let sub = (sy * 4 + sx) as usize;
            let cycle = (frame >> 4) & 255;
            let dither = (gi_ign(low.0, low.1, frame & 15) + cycle as f32 * 0.618_034).fract();
            if dither < 0.5 {
                coarse_hits[sub] += 1;
            } else {
                fine_hits[sub] += 1;
            }
        }
        for sub in 0..16 {
            assert!(
                fine_hits[sub] >= 7 && coarse_hits[sub] >= 7,
                "low={low:?} sub={sub} 细/粗命中失衡：fine={} coarse={}",
                fine_hits[sub],
                coarse_hits[sub]
            );
        }
    }
}
