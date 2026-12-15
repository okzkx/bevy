//! GI 着色器与调度器的不变量契约单测（原错放在 `render/ray_tracing/mod.rs`，13.2 迁回本模块）。

use bevy::math::Vec3;

#[test]
fn skipped_estimation_preserves_both_ping_pong_versions() {
    let source = include_str!("../../../../shaders/scene/gi/estimation.wgsl");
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
    let source = include_str!("../../../../shaders/scene/gi/temporal_filter.wgsl");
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
fn viewport_border_normals_use_valid_inward_differences() {
    let source = include_str!("../../../../shaders/common/gi_cell.wgsl");
    for guard in [
        "uv.x >= texel.x && uv.x <= 1.0 - texel.x",
        "uv.x < texel.x",
        "uv.x > 1.0 - texel.x",
        "uv.y < texel.y",
        "uv.y > 1.0 - texel.y",
        "dot(cross_normal, cross_normal) < 1e-24",
    ] {
        assert!(
            source.contains(guard),
            "missing border/degeneracy guard: {guard}"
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
    let source = include_str!("../../../../shaders/scene/gi/eviction.wgsl");
    let age_gate = source.find("if (age <= gi.frame.y)").expect("age gate");
    let demotion = source
        .find("if (gi.frame.z != 0u)")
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
    let guide = include_str!("../../../../shaders/scene/gi/screen_guide.wgsl");
    let gather = include_str!("../../../../shaders/scene/gi/screen_gather.wgsl");
    assert!(guide.contains("var guide_pixel = min(low_to_full(low, vec2u(1u, 1u)), last_pixel);"));
    assert!(guide.contains("guide_offset = pixel - low * 4u;"));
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
fn screen_gather_color_does_not_depend_on_sample_phase() {
    let source = include_str!("../../../../shaders/scene/gi/screen_gather.wgsl");
    assert!(source.contains("var acc_l0 = reference.l0;"));
    assert!(source.contains("var weight_sum = 1.0;"));
    assert!(!source.contains("var weight_sum = 0.0;"));
    assert!(source.contains("let coverage = select(0.0, edge_fade, reference.usable);"));
    assert!(source.contains("l1_encode_rgb("));
    assert!(!source.contains("let coverage = 1.0;"));
}

#[test]
fn patch_allocation_epoch_is_unique_per_frame() {
    let seed = include_str!("../../../../shaders/scene/gi/patch_alloc.wgsl");
    let bounce = include_str!("../../../../shaders/scene/gi/bounce_alloc.wgsl");
    assert!(!seed.contains("push.frame_index | 1u"));
    assert!(!bounce.contains("gi.frame.x | 1u"));
    assert!(seed.contains("let epoch = push.frame_index * 2u + 1u;"));
    assert!(bounce.contains("let epoch = gi.frame.x * 2u + 1u;"));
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
    let compression = include_str!("../../../../shaders/common/gi_compression.wgsl");
    let estimation = include_str!("../../../../shaders/scene/gi/estimation.wgsl");
    assert!(
        compression.contains("return max(l0 + l1x * n.x + l1y * n.y + l1z * n.z, vec3f(0.0));")
    );
    assert!(estimation.contains("return max(lookup_eval(previous, n), vec3f(0.0));"));
    let l0 = Vec3::new(1.0, 2.0, 3.0);
    let l1 = l0 * 2.0;
    assert_eq!((l0 - l1).max(Vec3::ZERO), Vec3::ZERO);
    assert_eq!((l0 + l1).max(Vec3::ZERO), l0 * 3.0);
}
