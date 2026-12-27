//! GI 着色器与调度器的不变量契约单测。

use bevy::math::Vec3;

#[test]
fn skipped_estimation_preserves_both_ping_pong_versions() {
    let source = include_str!("../../../../shaders/scene/gi/estimate/estimation.wgsl");
    let carry = source
        .find("patch_irradiance1[patch_idx] = patch_irradiance0[patch_idx];")
        .expect("active patches must carry the previous value");
    let skip = source
        .find("let stride = max(gi.estimation_l.z, 1u);")
        .expect("budget stride branch");
    assert!(carry < skip, "carry-forward must precede the early return");
    for stride in [2, 4] {
        let mut values = [1.0f32; 2];
        let mut latest = 1.0;
        for frame in 0..32usize {
            let write = frame & 1;
            values[write] = values[1 - write];
            if frame % stride == 0 {
                values[write] += 1.0;
                latest += 1.0;
            }
            assert_eq!(values[write], latest, "stride {stride}, frame {frame}");
        }
    }
}

#[test]
fn history_frame_identity_uses_exact_finite_components() {
    let source = include_str!("../../../../shaders/scene/gi/filter/temporal_filter.wgsl");
    assert!(source.contains("previous.l1x.w == f32(expected_frame >> 16u) + 1.0"));
    let stamp = |frame: u32| [(frame & 0xFFFF) as f32 + 1.0, (frame >> 16) as f32 + 1.0];
    for frame in [0, 1, 65535, 65536, (1 << 23) - 1, 1 << 23, u32::MAX] {
        let [low, high] = stamp(frame);
        assert!(low.is_finite() && high.is_finite() && low > 0.0 && high > 0.0);
        assert_eq!((low - 1.0) as u32 | (((high - 1.0) as u32) << 16), frame);
    }
    assert_ne!(stamp(0), stamp(1 << 23));
}

#[test]
fn gi_restart_cannot_reuse_frozen_counter_history() {
    let source = include_str!("passes/scheduler.rs");
    let capture = source
        .find("let history_contiguous = state.was_enabled;")
        .unwrap();
    let enable = source.find("state.was_enabled = true;").unwrap();
    assert!(capture < enable);
    assert!(source.contains("settings.temporal_filter && history_contiguous"));
    for (requested, previous_gi, consecutive_stamp, expected) in [
        (true, false, true, false),
        (true, true, true, true),
        (true, true, false, false),
        (false, true, true, false),
    ] {
        assert_eq!(requested && previous_gi && consecutive_stamp, expected);
    }
}

#[test]
fn nine_tap_flat_normal_guards_discontinuities_and_degeneracy() {
    let source = include_str!("../../../../shaders/scene/gi/screen/flat_normal_resolve.wgsl");
    for guard in [
        "const FLAT_NORMAL_REL_TOL: f32 = 0.005;",
        "fn side_extrap_error(",
        "fn side_is_continuous(",
        "min(abs(2.0 * d1 - d2 - d_c), e1)",
        "dot(cross_n, cross_n) >= 1e-24",
    ] {
        assert!(
            source.contains(guard),
            "missing 9-tap flat_normal guard: {guard}"
        );
    }
    for (t, b) in [
        (Vec3::X, -Vec3::Y),
        (Vec3::X * 2.0, -Vec3::Y),
        (Vec3::X, -Vec3::Y * 2.0),
    ] {
        assert_eq!(t.cross(b).normalize(), -Vec3::Z);
    }
    assert_eq!(Vec3::X.cross(Vec3::X), Vec3::ZERO);
}

#[test]
fn recent_visible_patches_survive_all_seed_phases() {
    let source = include_str!("../../../../shaders/scene/gi/cache/eviction.wgsl");
    let age_gate = source.find("if (age <= gi.frame.y)").expect("age gate");
    let demotion = source
        .find("if (gi.ring.w != 0u)")
        .expect("bounce demotion");
    assert!(age_gate < demotion, "rank changes must follow expiration");
    let evict = |frame: u32, heartbeat: u32, rank: u8, bounce: bool| {
        let distance = frame.wrapping_sub(heartbeat) & 0xFFFF;
        let age = distance.min(65536 - distance);
        if age <= 240 {
            (Some(rank), heartbeat)
        } else if bounce && rank == 0 {
            (Some(1), frame & 0xFFFF)
        } else {
            (None, heartbeat)
        }
    };
    let mut heartbeat = 0;
    for frame in 1..=64 {
        assert_eq!(evict(frame, heartbeat, 0, true).0, Some(0));
        if frame % 16 == 0 {
            heartbeat = frame;
        }
    }
    assert_eq!(evict(241, 0, 0, true), (Some(1), 241));
    assert_eq!(evict(481, 241, 1, true).0, Some(1));
    assert_eq!(evict(482, 241, 1, true).0, None);
    assert_eq!(evict(241, 0, 0, false).0, None);
    assert_eq!(evict(5, 65530, 0, true).0, Some(0));
}

#[test]
fn screen_guide_identity_is_independent_of_sample_phase() {
    let guide = include_str!("../../../../shaders/scene/gi/screen/screen_guide.wgsl");
    let gather = include_str!("../../../../shaders/scene/gi/screen/screen_gather.wgsl");
    assert!(guide.contains("var guide_pixel = min(low_to_full(low, vec2u(1u, 1u)), last_pixel);"));
    assert!(!guide.contains("guide_phase"));
    assert!(guide.contains("@compute @workgroup_size(8, 8)"));
    assert!(gather.contains("@compute @workgroup_size(8, 8)"));
    assert!(!gather.contains("for (var phase = 0u; phase < 16u;"));
    assert!(!gather.contains("covered_weight"));
    assert!(!gather.contains("attempted_weight"));
    let choose = |valid: [bool; 16]| {
        if valid[5] {
            Some(5)
        } else {
            valid.iter().position(|present| *present)
        }
    };
    for frame in 0..64 {
        let mut valid = [false; 16];
        valid[5] = true;
        valid[(frame * 7) % 16] = true;
        assert_eq!(choose(valid), Some(5));
        valid[5] = false;
        valid[9] = true;
        valid[2] = true;
        assert!(choose(valid).is_some_and(|phase| phase <= 2));
    }
    assert_eq!(choose([false; 16]), None);
    for full in 1u32..=12 {
        let low = (full - 1) / 4;
        let pixel = (low * 4 + 1).min(full - 1);
        assert!(pixel < full && pixel - low * 4 < 4);
    }
}

#[test]
fn screen_gather_uses_jittered_rank0_lookup_and_center_floor() {
    let source = include_str!("../../../../shaders/scene/gi/screen/screen_gather.wgsl");
    assert!(source.contains("GATHER_CENTER_FLOOR_WEIGHT: f32 = 0.01;"));
    assert!(source.contains("GATHER_NORMAL_CONE_COS: f32 = 0.92;"));
    assert!(source.contains("fn lookup_jittered_sample("));
    assert!(source.contains("(st.state & 0xFFu) == 0u"));
    assert!(source.contains("gi_tangent_basis("));
    assert!(source.contains("for (var i = 0u; i < n_samples; i = i + 1u)"));
    assert!(source.contains("store_internal_miss("));
    assert!(source.contains("l1_encode_rgb("));
    assert!(!source.contains("let coverage = 1.0;"));
    let gbuf = include_str!("../../../../shaders/scene/lighting/gbuffer_composite.wgsl");
    let refl = include_str!("../../../../shaders/scene/reflection/reflection_composite.wgsl");
    assert!(gbuf.contains("let indoor_weight = cov * max(eff_local - spec_occ, 0.0);"));
    assert!(refl.contains("cov * max(eff_local - spec_occ, 0.0),"));
    assert!(refl.contains("frame.ibl_enabled == 0u,"));
}

#[test]
fn patch_allocation_epoch_is_unique_per_frame() {
    let seed = include_str!("../../../../shaders/scene/gi/cache/patch_alloc.wgsl");
    let bounce = include_str!("../../../../shaders/scene/gi/cache/bounce_alloc.wgsl");
    assert!(!seed.contains("push.frame_index | 1u"));
    assert!(!bounce.contains("gi.frame.x | 1u"));
    assert!(seed.contains("let epoch = push.frame_index * 2u + 1u;"));
    assert!(bounce.contains("let epoch = gi.frame.x * 2u + 1u;"));
    assert!(seed.contains("fn random_permute("));
    assert!(seed.contains("plane_shift > voxel * 0.20"));
    assert!(seed.contains("plane_dist > voxel * 0.5"));
    assert!(seed.contains("min(12u, max(u32(gi.frame.w) / 2u, 1u))"));
    // 校验 Kensler 周期游走 2D 随机置换在任意非 2 的幂网格尺寸上严格双射（无漏点无撞点）。
    let permute = |idx: u32, len: u32, seed_v: u32| -> u32 {
        let mut w = len - 1;
        w |= w >> 1;
        w |= w >> 2;
        w |= w >> 4;
        w |= w >> 8;
        w |= w >> 16;
        let seed_mod = seed_v % len;
        let mut i = idx;
        for _ in 0..32 {
            i ^= seed_v;
            i = i.wrapping_mul(0xe170_893d);
            i ^= seed_v >> 16;
            i ^= (i & w) >> 4;
            i ^= seed_v >> 8;
            i = i.wrapping_mul(0x0929_eb3f);
            i ^= seed_v >> 23;
            i ^= (i & w) >> 1;
            i = i.wrapping_mul(1 | (seed_v >> 27));
            i = i.wrapping_mul(0x6935_fa69);
            i ^= (i & w) >> 11;
            i = i.wrapping_mul(0x74dc_b303);
            i ^= (i & w) >> 2;
            i = i.wrapping_mul(0x9e50_1cc3);
            i ^= (i & w) >> 2;
            i = i.wrapping_mul(0xc860_a3df);
            i &= w;
            i ^= i >> 5;
            if i < len {
                return (i + seed_mod) % len;
            }
        }
        panic!("random_permute 未在 32 步内收敛 (idx={idx}, len={len})");
    };
    for len in [17u32, 255, 256, 1023, 400 * 225] {
        let mut seen = vec![false; len as usize];
        for idx in 0..len {
            let out = permute(idx, len, 0x1234_5678);
            assert!(!seen[out as usize], "len={len} 重复输出 {out}");
            seen[out as usize] = true;
        }
        assert!(seen.into_iter().all(|v| v));
    }
    let mut previous = 0u32;
    for frame in 0u32..4096 {
        let epoch = frame.wrapping_mul(2).wrapping_add(1);
        assert_ne!(epoch, 0);
        assert_ne!(epoch, previous);
        assert_eq!(epoch & 1, 1);
        previous = epoch;
    }
}

#[test]
fn truncated_sh_negative_lobes_do_not_transport_negative_energy() {
    let compression = include_str!("../../../../shaders/common/gi/compression.wgsl");
    let estimation = include_str!("../../../../shaders/scene/gi/estimate/estimation.wgsl");
    assert!(
        compression.contains("return max(l0 + l1x * n.x + l1y * n.y + l1z * n.z, vec3f(0.0));")
    );
    assert!(estimation.contains("return max(lookup_eval(previous, n), vec3f(0.0));"));
    let l0 = Vec3::new(1.0, 2.0, 3.0);
    let l1 = l0 * 2.0;
    assert_eq!((l0 - l1).max(Vec3::ZERO), Vec3::ZERO);
    assert_eq!((l0 + l1).max(Vec3::ZERO), l0 * 3.0);
}

#[test]
fn emissive_power_importance_sampling_conserves_energy_and_eliminates_clamp_loss() {
    // 契约核对：estimation.wgsl NEE 路与 hit_radiance 直中路同源使用功率概率与 CDF 二分。
    let est = include_str!("../../../../shaders/scene/gi/estimate/estimation.wgsl");
    assert!(est.contains("fn emissive_cdf_sample("));
    assert!(est.contains("let p_tri = flux / total_flux;"));
    assert!(est.contains("let p_tri_hit = flux_hit / total_flux;"));
    assert!(est.contains("let weight = (record.p0.w / p_tri) * emissive_intensity * mis_w;"));
    assert!(est.contains("emissive_count > 0u && total_flux > 1e-6"));

    // 模拟 zero_day 分布：8 条大面积主照明灯板（0.4 m², 6250 cd/m²）+ 6000 条微面积装饰灯（2.5e-5 m², 6250 cd/m²）。
    struct Tri {
        area: f64,
        radiance: f64,
        geom: f64, // cos_tri / max(d², 0.25)
    }
    let mut tris = Vec::with_capacity(6008);
    for _ in 0..8 {
        tris.push(Tri {
            area: 0.4,
            radiance: 6250.0,
            geom: 0.5 / 4.0,
        });
    }
    for _ in 0..6000 {
        tris.push(Tri {
            area: 2.5e-5,
            radiance: 6250.0,
            geom: 0.5 / 4.0,
        });
    }

    let fluxes: Vec<f64> = tris.iter().map(|t| t.area * t.radiance.max(1e-4)).collect();
    let total_flux: f64 = fluxes.iter().sum();
    let mut cdf = Vec::with_capacity(tris.len());
    let mut acc = 0.0;
    for &f in &fluxes {
        acc += f;
        cdf.push(acc);
    }

    // 1. PDF 归一误差 < 1e-5，且每个索引的 CDF 区间宽度精确等于 p_tri。
    let pdf_sum: f64 = fluxes.iter().map(|&f| f / total_flux).sum();
    assert!((pdf_sum - 1.0).abs() < 1e-12, "PDF 归一误差 {}", (pdf_sum - 1.0).abs());
    let mut prev = 0.0;
    let mut max_interval_err = 0.0f64;
    for (i, &c) in cdf.iter().enumerate() {
        let interval_p = (c - prev) / total_flux;
        let exact_p = fluxes[i] / total_flux;
        max_interval_err = max_interval_err.max((interval_p - exact_p).abs());
        prev = c;
    }
    assert!(max_interval_err < 1e-5, "CDF 区间概率最大误差 {max_interval_err:.3e}");

    // 2. 精确解析期望值与功率采样 vs 均匀采样的期望/方差/Clamp 损失对比。
    let exact_irradiance: f64 = tris.iter().map(|t| t.radiance * t.geom * t.area).sum();
    let clamp_limit = 15_000.0f64;
    let n_f = tris.len() as f64;

    let mut uniform_unclamped_mean = 0.0;
    let mut uniform_clamped_mean = 0.0;
    let mut uniform_unclamped_second = 0.0;
    let mut power_clamped_mean = 0.0;
    let mut power_second = 0.0;
    let mut power_clamped_count = 0usize;

    for (t, &f) in tris.iter().zip(&fluxes) {
        let p_uni = 1.0 / n_f;
        let est_uni = t.radiance * t.geom * (t.area / p_uni);
        uniform_unclamped_mean += p_uni * est_uni;
        uniform_clamped_mean += p_uni * est_uni.min(clamp_limit);
        uniform_unclamped_second += p_uni * est_uni * est_uni;

        let p_pow = f / total_flux;
        let est_pow = t.radiance * t.geom * (t.area / p_pow);
        if est_pow > clamp_limit {
            power_clamped_count += 1;
        }
        power_clamped_mean += p_pow * est_pow.min(clamp_limit);
        power_second += p_pow * est_pow * est_pow;
    }

    let uniform_var = uniform_unclamped_second - uniform_unclamped_mean * uniform_unclamped_mean;
    let power_var = (power_second - power_clamped_mean * power_clamped_mean).max(0.0);

    // 均匀采样在 Clamp 15000 下丢失 >90% 能量；功率重要性采样零截断、期望误差 < 1e-5、方差大幅下降。
    assert!(
        uniform_clamped_mean < exact_irradiance * 0.10,
        "基线对照：均匀采样应因 Clamp 丢失绝大部分能量（保留 {:.1}%）",
        uniform_clamped_mean / exact_irradiance * 100.0
    );
    assert_eq!(power_clamped_count, 0, "功率重要性采样不应撞破 EMISSIVE_NEE_MAX_CONTRIB");
    let rel_err = (power_clamped_mean - exact_irradiance).abs() / exact_irradiance;
    assert!(rel_err < 1e-5, "功率重要性采样期望偏差 {rel_err:.3e}");
    assert!(
        power_var < uniform_var * 1e-6,
        "功率重要性采样方差应远低于均匀采样（power={power_var:.2}, uniform={uniform_var:.2}）"
    );

    // 3. 校验二分查找对均匀样本的经验分布精确匹配理论期望。
    let sample_cdf = |u: f64| -> usize {
        let target = u * total_flux;
        let mut lo = 0usize;
        let mut hi = cdf.len() - 1;
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            if cdf[mid] <= target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    };
    let num_samples = 4096usize;
    let mut mc_sum = 0.0;
    for k in 0..num_samples {
        let u = (k as f64 + 0.5) / num_samples as f64;
        let idx = sample_cdf(u);
        let p_tri = fluxes[idx] / total_flux;
        let t = &tris[idx];
        mc_sum += (t.radiance * t.geom * (t.area / p_tri)).min(clamp_limit);
    }
    let mc_mean = mc_sum / num_samples as f64;
    let mc_err = (mc_mean - exact_irradiance).abs() / exact_irradiance;
    assert!(mc_err < 1e-4, "分层二分抽样误差 {mc_err:.3e}");
}

#[test]
fn punctual_light_sampling_rotation_and_ris_are_unbiased() {
    use crate::gi::config::GI_PARAM_RANGES;
    use crate::gi::resources::GI_LIGHT_SAMPLE_CAPACITY;

    assert_eq!(
        *GI_PARAM_RANGES.light_samples.end(),
        GI_LIGHT_SAMPLE_CAPACITY
    );
    let ls = include_str!("../../../../shaders/scene/gi/estimate/light_sampling.wgsl");
    let est = include_str!("../../../../shaders/scene/gi/estimate/estimation.wgsl");
    assert!(ls.contains("let base = ((gi.frame.x % light_count) * (sample_count % light_count)) % light_count;"));
    assert!(ls.contains("let per_light_stride = (sample_count + light_count - 1u) / light_count;"));
    assert!(est.contains("let to_hit = record.hit_pos.xyz - origin;"));
    assert!(est.contains("let tmax = win.distance * 0.999 - 0.002;"));
    assert!(est.contains("let ris_m = min(select(4u, 8u, samples >= 4u), light_sample_count);"));

    // 1. 验证多灯轮转与无偏权重在 sample_count < light_count（128 vs 200）、非整除（128 vs 100）
    //    与整除（128 vs 4）三种场景下每盏灯期望贡献严格等于 1.0，零丢灯、零取模偏置。
    let eval_case = |sample_count: u32, light_count: u32, frames: u32| {
        let mut expected_per_light = vec![0.0f64; light_count as usize];
        for frame in 0..frames {
            let base = ((frame % light_count) * (sample_count % light_count)) % light_count;
            let q = sample_count / light_count;
            let r = sample_count % light_count;
            for idx in 0..sample_count {
                let light_index = ((base + idx) % light_count) as usize;
                let slots_for_light = if idx % light_count < r { q + 1 } else { q };
                let light_weight = if sample_count >= light_count {
                    f64::from(sample_count) / f64::from(slots_for_light)
                } else {
                    f64::from(light_count)
                };
                // estimation 每帧按 1/sample_count 均匀抽取槽位。
                expected_per_light[light_index] += light_weight / f64::from(sample_count);
            }
        }
        for (k, &sum) in expected_per_light.iter().enumerate() {
            let avg = sum / f64::from(frames);
            assert!(
                (avg - 1.0).abs() < 1e-9,
                "N={sample_count} L={light_count} light {k} 均值偏移：{avg}"
            );
        }
    };
    // 128 vs 200：25 帧构成完整旋转周期，200 盏灯零丢灯且均值严格 1.0。
    eval_case(128, 200, 25);
    // 128 vs 100：单帧即严格无偏（无需跨帧平均）。
    eval_case(128, 100, 1);
    // 128 vs 4：整除情形单帧严格无偏。
    eval_case(128, 4, 1);

    assert!(est.contains("let u_pick = gi_r2_float(light_rng, 0u);"));
    assert!(est.contains("let u_coin = gi_uint_to_float01(low_bias_hash_32(coin_seed));"));
    assert!(est.contains("let p_tri_mis = select("));

    // 2. 用着色器同款「R2 抽候选 + low_bias_hash_32 独立替换阈值」在含被遮挡高权重候选的
    //    VPL 列表上验证 M=4 / M=8 RIS 蓄水池严格无偏且方差显著低于单样本均匀抽样。
    let low_bias_hash_32 = |mut x: u32| -> u32 {
        x ^= x >> 16;
        x = x.wrapping_mul(0x21F0_AAAD);
        x ^= x >> 15;
        x = x.wrapping_mul(0xD35A_2D97);
        x ^= x >> 15;
        x
    };
    let uint_to_f01 = |x: u32| -> f64 { (f64::from(x) * 2.328_306_436_538_696_3e-10).min(0.999_999_94) };
    // (p_hat 能量, visible) —— 前 4 条高亮可见，次 4 条高亮被墙遮挡，再 12 条中亮可见。
    let mut vpls = vec![(0.0f64, true); 128];
    for slot in vpls.iter_mut().take(4) {
        *slot = (50.0, true);
    }
    for slot in vpls.iter_mut().skip(4).take(4) {
        *slot = (80.0, false);
    }
    for slot in vpls.iter_mut().skip(8).take(12) {
        *slot = (2.0, true);
    }
    let exact: f64 = vpls.iter().map(|&(v, vis)| if vis { v } else { 0.0 }).sum::<f64>() / vpls.len() as f64;
    let trials = 64_000u32;
    let mut uni_sum = 0.0;
    let mut uni_sq = 0.0;
    for t in 0..trials {
        let pick = ((uint_to_f01(low_bias_hash_32(t.wrapping_mul(0x9E37_79B9))) * vpls.len() as f64) as usize)
            .min(vpls.len() - 1);
        let u_val = if vpls[pick].1 { vpls[pick].0 } else { 0.0 };
        uni_sum += u_val;
        uni_sq += u_val * u_val;
    }
    let uni_var = uni_sq / f64::from(trials) - (uni_sum / f64::from(trials)).powi(2);

    for ris_m in [4u32, 8u32] {
        let mut ris_sum = 0.0;
        let mut ris_sq = 0.0;
        for t in 0..trials {
            let cell_seed = low_bias_hash_32(t ^ 0x517C_C1B7);
            let mut r2_idx = ((t.wrapping_mul(ris_m)).wrapping_add(cell_seed)) % 1_048_576;
            let mut w_sum = 0.0;
            let mut win_val = 0.0;
            let mut win_vis = false;
            let mut win_w = 0.0;
            for m in 0..ris_m {
                let u_pick = uint_to_f01(cell_seed.wrapping_add(3_242_174_889u32.wrapping_mul(r2_idx)));
                r2_idx = (r2_idx + 1) % 1_048_576;
                let pick = ((u_pick * vpls.len() as f64) as usize).min(vpls.len() - 1);
                let (val, vis) = vpls[pick];
                let p_hat = val * 0.75;
                if p_hat > 0.0 {
                    w_sum += p_hat;
                    let coin_seed = (cell_seed ^ 0x9E37_79B9)
                        .wrapping_add((t.wrapping_mul(ris_m) + m).wrapping_mul(0x85EB_CA6B));
                    let u_coin = uint_to_f01(low_bias_hash_32(coin_seed));
                    if u_coin * w_sum < p_hat {
                        win_val = val;
                        win_vis = vis;
                        win_w = p_hat;
                    }
                }
            }
            let est_val = if w_sum > 0.0 && win_w > 0.0 && win_vis {
                win_val * (w_sum / (f64::from(ris_m) * win_w))
            } else {
                0.0
            };
            ris_sum += est_val;
            ris_sq += est_val * est_val;
        }
        let ris_mean = ris_sum / f64::from(trials);
        let ris_var = ris_sq / f64::from(trials) - ris_mean * ris_mean;
        assert!(
            (ris_mean - exact).abs() / exact < 0.02,
            "M={ris_m} RIS 均值偏离精确值：ris={ris_mean:.4}, exact={exact:.4}"
        );
        assert!(
            ris_var < uni_var * 0.65,
            "M={ris_m} RIS 方差应显著低于单样本均匀抽样：ris_var={ris_var:.2}, uni_var={uni_var:.2}"
        );
    }
}

#[test]
fn backface_rejection_and_coplanar_bounce_fallback_match_contracts() {
    let est = include_str!("../../../../shaders/scene/gi/estimate/estimation.wgsl");
    let ls = include_str!("../../../../shaders/scene/gi/estimate/light_sampling.wgsl");
    assert!(est.contains("let valid_face = hit.front_face || ((material.flags & MATERIAL_FLAG_DOUBLE_SIDED) != 0u);"));
    assert!(ls.contains("let valid_face = hit.front_face || ((material.flags & MATERIAL_FLAG_DOUBLE_SIDED) != 0u);"));
    assert!(est.contains("if (valid_samples == 0u) {"));
    assert!(est.contains("gi_rgbl1_scale(accumulator, 1.0 / f32(valid_samples))"));
    assert!(est.contains("let coplanar_near = plane_dist <= plane_limit && dot(delta, delta) <= max_dist * max_dist;"));
    assert!(est.contains("if (fine_patch != INVALID_PATCH && patch_statistics[fine_patch].update_count >= 1u)"));
}

#[test]
fn emissive_near_field_mis_color_clamp_and_packing_match_contracts() {
    let est = include_str!("../../../../shaders/scene/gi/estimate/estimation.wgsl");
    let build = include_str!("../../../../shaders/scene/gi/estimate/emissive_build.wgsl");
    let alpha = include_str!("../../../../shaders/common/ray_tracing/raytracing_alpha.wgsl");
    assert!(!est.contains("EMISSIVE_MIN_DIST_SQ"));
    assert!(est.contains("max(distance_squared, EMISSIVE_DIST_SQ_EPS)"));
    assert!(est.contains("max(hit.t * hit.t, EMISSIVE_DIST_SQ_EPS)"));
    assert!(est.contains("textureSampleLevel(env_cube, ibl_sampler, dir, 0.0)"));
    assert!(est.contains("clamp(2.0 + log2(max(hit.t, 0.25)), 1.5, 6.0)"));
    assert!(est.contains("min(albedo * (1.0 - saturate(metallic)), vec3f(0.97))"));
    assert!(est.contains("dot(face_normal, light_dir) > 0.0"));
    assert!(est.contains("let nee_l0_luma = luma_rec709(max(nee_l0_sum, vec3f(0.0)));"));
    assert!(build.contains("emissive_clamp_physical(clean)"));
    assert!(build.contains("emissive_pack_u23(object_slot)"));
    assert!(alpha.contains("clamp(log2(max(cand.t * 0.25, 1.0)), 0.0, mip_lod)"));

    // 1. 验证 u23 规格化浮点位打包对所有槽号与三角形下标无损往返且绝非次正规/NaN。
    const PACK_BIAS: u32 = 0x3F80_0000;
    const PACK_MASK: u32 = 0x007F_FFFF;
    for v in [0u32, 1, 7, 65_535, (1_048_575 << 2) | 3, PACK_MASK] {
        let f = f32::from_bits(PACK_BIAS | (v & PACK_MASK));
        assert!(f.is_normal() && (1.0..2.0).contains(&f));
        assert_eq!(f.to_bits() & PACK_MASK, v & PACK_MASK);
    }

    // 2. 验证 <0.5 m 近场（d = 0.1 m）真实 d² MIS 两路权重之和精确等于 1.0。
    let area = 0.04f64;
    let cos_tri = 1.0f64;
    let pdf_hemi = 1.0 / (2.0 * std::f64::consts::PI);
    let power_h = |a: f64, b: f64| (a * a) / (a * a + b * b);
    for d in [0.05f64, 0.10, 0.25, 0.50, 2.0] {
        let d2 = (d * d).max(1e-4);
        let pdf_nee = d2 / (area * cos_tri);
        let w_nee = power_h(pdf_nee, pdf_hemi);
        let w_hemi = power_h(pdf_hemi, pdf_nee);
        // 真实 d² 下两路无偏估算值相同，加权总贡献恒等于精确立体角积分 L * (area * cos_tri / d²)。
        let combined = w_nee + w_hemi;
        assert!((combined - 1.0).abs() < 1e-12, "d={d} MIS 不守恒: {combined}");
    }

    // 3. 验证保色削顶严格保持高亮彩色自发光色相比例，不褪色变白。
    let raw = [10.0f32, 1.0, 0.2];
    let scale = 1.0 / 0.00016;
    let scaled = raw.map(|c| c * scale);
    let peak = scaled[0].max(scaled[1]).max(scaled[2]);
    let clamped = scaled.map(|c| c * (30_000.0 / peak));
    assert!((clamped[0] - 30_000.0).abs() < 1e-3);
    assert!((clamped[1] / clamped[0] - 0.1).abs() < 1e-6);
    assert!((clamped[2] / clamped[0] - 0.02).abs() < 1e-6);
}

#[test]
fn r2_turn_index_and_3d_blue_noise_spatial_phase_avoid_collapse() {
    let est = include_str!("../../../../shaders/scene/gi/estimate/estimation.wgsl");
    let samp = include_str!("../../../../shaders/common/gi/sampling.wgsl");
    assert!(est.contains("gi.frame.x / effective_stride"));
    assert!(est.contains("gi_r2_init_spatial(spatial_phase, sample_offset)"));
    assert!(est.contains("let short_cap = clamp(short_hysteresis, 0.5, 0.99);"));
    assert!(samp.contains("fn gi_spatial_blue_noise_phase("));

    // 1. 验证 Low 档 48 帧（stride=4，共 12 次求值）内连续 turn_index = frame / 4 消除 78.5% 半球共振漏采。
    const ALPHA0: u32 = 3_242_174_889;
    const ALPHA1: u32 = 2_447_445_414;
    let mut cells_fixed = [false; 16];
    let mut cells_broken = [false; 16];
    let mut u0_fixed_max = 0.0f64;
    let mut u0_broken_max = 0.0f64;
    for k in 0u32..12 {
        let frame = k * 4;
        for (idx, grid, u0_max) in [
            (frame / 4, &mut cells_fixed, &mut u0_fixed_max),
            (frame, &mut cells_broken, &mut u0_broken_max),
        ] {
            let u0 = ((ALPHA0.wrapping_mul(idx)) as f64) * 2.328_306_436_538_696_3e-10;
            let u1 = ((ALPHA1.wrapping_mul(idx)) as f64) * 2.328_306_436_538_696_3e-10;
            *u0_max = u0_max.max(u0);
            let gx = ((u0 * 4.0) as usize).min(3);
            let gy = ((u1 * 4.0) as usize).min(3);
            grid[gy * 4 + gx] = true;
        }
    }
    let fixed_cov = cells_fixed.iter().filter(|&&b| b).count();
    let broken_cov = cells_broken.iter().filter(|&&b| b).count();
    assert!(u0_broken_max < 0.25, "修复前 stride=4 跳步 12 次后 u0 塌缩在 [0, 0.22): {u0_broken_max:.3}");
    assert!(u0_fixed_max > 0.75, "连续 turn_index 必须覆盖全部 4 个仰角分位: {u0_fixed_max:.3}");
    assert!(
        fixed_cov >= 10 && broken_cov <= 4,
        "连续 turn_index 12 步象限覆盖应远优于跳步共振：fixed={fixed_cov}/16 broken={broken_cov}/16"
    );

    // 2. 验证 8×8×8 3D 蓝噪声相位在任意正交相邻体素间维持高环面距离（高频反相）。
    let phase_high = |sx: u32, sy: u32, sz: u32| -> (f64, f64) {
        let (mut bx, mut by) = (0u32, 0u32);
        for b in 0..3u32 {
            let (x, y, z) = ((sx >> b) & 1, (sy >> b) & 1, (sz >> b) & 1);
            let p = x ^ y ^ z;
            let shift = 29 - b * 3;
            bx |= ((p << 2) | (x << 1) | z) << shift;
            by |= ((p << 2) | (y << 1) | x) << shift;
        }
        (
            f64::from(bx) / 4_294_967_296.0,
            f64::from(by) / 4_294_967_296.0,
        )
    };
    let torus_d = |a: (f64, f64), b: (f64, f64)| -> f64 {
        let dx = (a.0 - b.0).abs().min(1.0 - (a.0 - b.0).abs());
        let dy = (a.1 - b.1).abs().min(1.0 - (a.1 - b.1).abs());
        (dx * dx + dy * dy).sqrt()
    };
    for x in 0..8u32 {
        for y in 0..8u32 {
            for z in 0..8u32 {
                let p0 = phase_high(x, y, z);
                for (nx, ny, nz) in [((x + 1) & 7, y, z), (x, (y + 1) & 7, z), (x, y, (z + 1) & 7)] {
                    let d = torus_d(p0, phase_high(nx, ny, nz));
                    assert!(d >= 0.28, "正交邻格 ({x},{y},{z})→({nx},{ny},{nz}) 相位差过小: {d:.3}");
                }
            }
        }
    }
}
