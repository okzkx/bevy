//! 门控状态机单元测试（从 `gate.rs` 分离保持单文件精炼）。

use super::*;
use crate::gi::config::GiQuality;

fn still_settings() -> GiSettings {
    GiSettings::default()
}

fn still_signals() -> GiStaticSignals {
    GiStaticSignals {
        scene_clean: true,
        light_writes_total: 7,
        env_key: GiEnvKey::new(
            [0.0, 1.0, 0.0, 0.0],
            [1.0, 0.9, 0.8, 1.0],
            [0.1, 0.1, 0.1, 1.0],
            (1, 0, 1.0),
            [0.0; 4],
        ),
        env_bake: false,
        settings_key: GiSettingsKey::new(&still_settings()),
        force_update: false,
        active_patches: 1000,
        converged_ratio: 0.99,
        variance_mean: 0.2,
    }
}

fn prime(state: &mut GiGateState) -> GiGateSnapshot {
    step_gi_gate(
        state,
        GiGateConfig::default(),
        still_signals(),
        true,
        true,
        false,
        0,
    )
}

fn converge(state: &mut GiGateState) {
    prime(state);
    for i in 1..=STATIC_FRAMES_TO_FREEZE {
        let _ = step_gi_gate(
            state,
            GiGateConfig::default(),
            still_signals(),
            true,
            true,
            false,
            i,
        );
    }
}

#[test]
fn freeze_requires_the_full_static_run() {
    let mut s = GiGateState::default();
    let primed = prime(&mut s);
    assert!(!primed.env_static && !primed.light_static && !primed.frozen);
    for _ in 1..STATIC_FRAMES_TO_FREEZE {
        let snap = step_gi_gate(
            &mut s,
            GiGateConfig::default(),
            still_signals(),
            true,
            true,
            false,
            0,
        );
        assert!(!snap.frozen);
    }
    let snap = step_gi_gate(
        &mut s,
        GiGateConfig::default(),
        still_signals(),
        true,
        true,
        false,
        0,
    );
    assert_eq!(snap.static_frames, STATIC_FRAMES_TO_FREEZE);
    assert!(snap.converged && snap.frozen);
}

#[test]
fn every_signal_blocks_freezing_and_resets_the_run() {
    for (label, mutate) in [
        ("相机移动", 0u8),
        ("场景脏", 1),
        ("灯光变化", 2),
        ("环境变化", 3),
        ("环境重烘", 4),
        ("设置变更", 5),
    ] {
        let mut s = GiGateState::default();
        converge(&mut s);
        let mut signals = still_signals();
        let camera_static = match mutate {
            0 => false,
            1 => {
                signals.scene_clean = false;
                true
            }
            2 => {
                signals.light_writes_total += 1;
                true
            }
            3 => {
                signals.env_key = GiEnvKey::new(
                    [0.0, -1.0, 0.0, 0.0],
                    [1.0; 4],
                    [0.1; 4],
                    (1, 0, 1.0),
                    [0.0; 4],
                );
                true
            }
            4 => {
                signals.env_bake = true;
                true
            }
            _ => {
                let mut changed = still_settings();
                changed.samples += 1;
                signals.settings_key = GiSettingsKey::new(&changed);
                true
            }
        };
        let snap = step_gi_gate(
            &mut s,
            GiGateConfig::default(),
            signals,
            camera_static,
            true,
            false,
            0,
        );
        assert_eq!(snap.static_frames, 0, "{label}");
        assert!(!snap.frozen, "{label}");
    }
}

#[test]
fn history_and_debug_view_gate_the_freeze_but_keep_the_run() {
    let mut s = GiGateState::default();
    prime(&mut s);
    for _ in 1..=STATIC_FRAMES_TO_FREEZE {
        let _ = step_gi_gate(
            &mut s,
            GiGateConfig::default(),
            still_signals(),
            true,
            false,
            false,
            0,
        );
    }
    assert!(!s.frozen);
    assert!(step_gi_gate(
        &mut s,
        GiGateConfig::default(),
        still_signals(),
        true,
        true,
        false,
        0
    )
    .frozen);
    let mut d = GiGateState::default();
    converge(&mut d);
    let snap = step_gi_gate(
        &mut d,
        GiGateConfig::default(),
        still_signals(),
        true,
        true,
        true,
        0,
    );
    assert!(snap.debug_view && !snap.frozen);
}

#[test]
fn disabled_config_and_refresh_interval_behave_correctly() {
    let off = GiGateConfig {
        enabled: false,
        refresh_interval: 0,
    };
    let mut s = GiGateState::default();
    for i in 0..=(STATIC_FRAMES_TO_FREEZE * 2) {
        let snap = step_gi_gate(&mut s, off, still_signals(), true, true, false, i);
        assert!(!snap.frozen && snap.skipped_total == 0);
    }
    let periodic = GiGateConfig {
        enabled: true,
        refresh_interval: 4,
    };
    let mut p = GiGateState::default();
    let _ = step_gi_gate(&mut p, periodic, still_signals(), true, true, false, 0);
    for _ in 1..=STATIC_FRAMES_TO_FREEZE {
        let _ = step_gi_gate(&mut p, periodic, still_signals(), true, true, false, 1);
    }
    let mut forced = 0;
    for i in 0..20u32 {
        let snap = step_gi_gate(&mut p, periodic, still_signals(), true, true, false, 100 + i);
        if !snap.frozen {
            forced += 1;
        }
    }
    assert!(forced > 0 && p.skipped_total > 0);
}

#[test]
fn camera_motion_stays_active_full_and_low_convergence_blocks_freeze() {
    let mut s = GiGateState::default();
    converge(&mut s);
    // 相机一动立刻回到主动轮转 Full（不再进入脆性 ScreenOnly 冻估计）
    let moving = step_gi_gate(
        &mut s,
        GiGateConfig::default(),
        still_signals(),
        false,
        true,
        false,
        100,
    );
    assert_eq!(moving.tier, GiGateTier::Full);
    assert!(!moving.frozen);

    // 全静止帧数达标但真实活跃收敛比不足阈值时，禁止过早冻结
    let mut low_conv = GiGateState::default();
    let mut sig = still_signals();
    sig.converged_ratio = 0.60;
    for i in 0..=(STATIC_FRAMES_TO_FREEZE + 10) {
        let snap = step_gi_gate(&mut low_conv, GiGateConfig::default(), sig, true, true, false, i);
        assert_eq!(snap.tier, GiGateTier::Full);
        assert!(!snap.frozen);
    }
    sig.converged_ratio = FREEZE_CONVERGED_THRESHOLD;
    let ready = step_gi_gate(&mut low_conv, GiGateConfig::default(), sig, true, true, false, 200);
    assert_eq!(ready.tier, GiGateTier::Frozen);
    assert!(ready.frozen);
}

#[test]
fn settings_key_is_bit_exact_and_excludes_debug_fields() {
    let base = still_settings();
    assert_eq!(GiSettingsKey::new(&base), GiSettingsKey::new(&base));
    let cases: [(&str, GiSettings); SETTINGS_KEY_SLOTS] = [
        ("estimation", GiSettings { estimation: !base.estimation, ..base }),
        ("seed", GiSettings { seed: !base.seed, ..base }),
        ("normal_source", GiSettings { normal_source: base.normal_source + 1, ..base }),
        ("samples", GiSettings { samples: base.samples + 1, ..base }),
        ("warmup", GiSettings { warmup: base.warmup + 1, ..base }),
        ("short_hysteresis", GiSettings { short_hysteresis: base.short_hysteresis + 0.01, ..base }),
        ("multi_bounce", GiSettings { multi_bounce: !base.multi_bounce, ..base }),
        ("bounce_alloc", GiSettings { bounce_alloc: !base.bounce_alloc, ..base }),
        ("budget", GiSettings { budget: base.budget.rotate_left(1), ..base }),
        ("emissive_intensity", GiSettings { emissive_intensity: base.emissive_intensity + 0.25, ..base }),
        ("light_samples", GiSettings { light_samples: base.light_samples + 1, ..base }),
        ("spatial_filter", GiSettings { spatial_filter: !base.spatial_filter, ..base }),
        ("spatial_radius", GiSettings { spatial_radius: base.spatial_radius + 0.5, ..base }),
        ("temporal_filter", GiSettings { temporal_filter: !base.temporal_filter, ..base }),
        ("temporal_smoothing", GiSettings { temporal_smoothing: base.temporal_smoothing + 0.05, ..base }),
        ("lookup_samples", GiSettings { lookup_samples: base.lookup_samples + 1, ..base }),
        ("denoise_passes", GiSettings { denoise_passes: base.denoise_passes + 1, ..base }),
        ("upsample_bilinear", GiSettings { upsample_bilinear: !base.upsample_bilinear, ..base }),
        ("scgi", GiSettings { scgi: !base.scgi, ..base }),
        ("patch_seeding", GiSettings { patch_seeding: !base.patch_seeding, ..base }),
        ("defrag_waves", GiSettings { defrag_waves: base.defrag_waves + 1, ..base }),
        ("force_update", GiSettings { force_update: !base.force_update, ..base }),
        ("mask_alpha_test", GiSettings { mask_alpha_test: !base.mask_alpha_test, ..base }),
        ("rotation_stride", GiSettings { rotation_stride: base.rotation_stride + 1, ..base }),
    ];
    for (label, changed) in cases {
        assert_ne!(GiSettingsKey::new(&base), GiSettingsKey::new(&changed), "{label}");
    }
    let noise = GiSettings {
        view: base.view + 1,
        form: base.form + 1,
        voxel_wire: !base.voxel_wire,
        voxel_wire_finest_only: !base.voxel_wire_finest_only,
        voxel_wire_shrink: base.voxel_wire_shrink + 0.1,
        quality: GiQuality::Custom,
        ..base
    };
    assert_eq!(GiSettingsKey::new(&base), GiSettingsKey::new(&noise));
}

#[test]
fn force_update_always_full() {
    let mut state = GiGateState::default();
    let forced = GiStaticSignals {
        force_update: true,
        settings_key: GiSettingsKey::new(&GiSettings {
            force_update: true,
            ..still_settings()
        }),
        ..still_signals()
    };
    for i in 0..(STATIC_FRAMES_TO_FREEZE * 3) {
        let snap = step_gi_gate(&mut state, GiGateConfig::default(), forced, true, true, false, i);
        assert_eq!(snap.tier, GiGateTier::Full);
        assert!(!snap.frozen && !snap.world_settled && snap.static_frames == 0 && snap.skipped_total == 0);
    }
    let normal = still_signals();
    let froze = (0..(STATIC_FRAMES_TO_FREEZE * 3)).any(|i| {
        step_gi_gate(&mut state, GiGateConfig::default(), normal, true, true, false, 1000 + i).frozen
    });
    assert!(froze);
}

#[test]
fn gate_config_and_env_key_helpers() {
    assert_eq!(parse_gate_config(None, None), GiGateConfig::default());
    assert!(!parse_gate_config(Some("0"), Some("8")).enabled);
    assert_eq!(parse_gate_config(Some("0"), Some("8")).refresh_interval, 8);
    let base = GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1; 4], (1, 0, 1.0), [0.0; 4]);
    assert_ne!(
        base,
        GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0, 1.0, 1.0, 2.0], [0.1; 4], (1, 0, 1.0), [0.0; 4])
    );
    assert_ne!(
        base,
        GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1; 4], (0, 0, 1.0), [0.0; 4])
    );
    assert_ne!(
        base,
        GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1; 4], (1, 1, 1.0), [0.0; 4])
    );
    assert_ne!(
        base,
        GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1; 4], (1, 0, 2.0), [0.0; 4])
    );
    assert_ne!(
        base,
        GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1; 4], (1, 0, 1.0), [1.0, 1.0, 1.0, 1.0])
    );
}

fn dir_at_deg(deg: f32) -> [f32; 4] {
    let rad = deg.to_radians();
    [ops::sin(rad), ops::cos(rad), 0.0, 0.0]
}

fn calm_response_input(deg: f32, outdoor_factor: f32) -> GiResponseInput {
    GiResponseInput {
        dir_to_light: dir_at_deg(deg),
        light_color: [100_000.0, 95_000.0, 90_000.0, 1.0],
        ambient_color: [100.0, 100.0, 100.0, 1.0],
        outdoor_factor,
        geometry_clean: true,
        streaming_active: false,
        model_only_small_move: false,
        light_static: true,
        env_bake: false,
        env_bake_sun_only: false,
        env_bake_delta: 0.0,
        settings_static: true,
    }
}

#[test]
fn sun_angle_response_is_monotonic_gentle_for_small_tweaks_and_fast_on_jumps() {
    let mut prev_sun_resp = 0.0f32;
    for deg in [0.1_f32, 1.0, 2.0, 5.0] {
        let mut st = GiResponseState::default();
        let _ = st.step(calm_response_input(0.0, 1.0));
        let out = st.step(calm_response_input(deg, 1.0));
        assert_eq!(
            out.strong_boost_frames, 0,
            "{deg}° 微调不应触发 16 帧剧变核爆"
        );
        assert!(
            out.sun_response > prev_sun_resp && out.sun_response < 0.86,
            "{deg}° 响应应严格单调且有界: prev={prev_sun_resp}, cur={}",
            out.sun_response
        );
        assert!(
            out.screen_temporal_alpha < 0.36,
            "{deg}° 屏幕时域 alpha 应保持平滑: {}",
            out.screen_temporal_alpha
        );
        prev_sun_resp = out.sun_response;
    }

    for jump_deg in [15.0_f32, 90.0] {
        let mut st = GiResponseState::default();
        let _ = st.step(calm_response_input(0.0, 1.0));
        let out = st.step(calm_response_input(jump_deg, 1.0));
        assert_eq!(out.strong_boost_frames, STRONG_BOOST_FRAMES);
        assert!((out.sun_response - 1.0).abs() < 1e-6);
        assert!((out.screen_temporal_alpha - MAX_SCREEN_TEMPORAL_ALPHA).abs() < 1e-5);
    }

    // 开关太阳必须触发强加速通道
    let mut st = GiResponseState::default();
    let _ = st.step(calm_response_input(30.0, 1.0));
    let mut sun_off = calm_response_input(30.0, 1.0);
    sun_off.light_color = [0.0, 0.0, 0.0, 0.0];
    let out = st.step(sun_off);
    assert_eq!(out.strong_boost_frames, STRONG_BOOST_FRAMES);
}

#[test]
fn enclosed_indoor_ignores_outdoor_sun_changes_but_boosts_on_local_light() {
    let mut st = GiResponseState::default();
    let _ = st.step(calm_response_input(0.0, 0.0));

    // 密闭室内下，室外太阳微调 1°、剧变 90° 以及纯太阳驱动 IBL 重烘均应零响应
    let micro = st.step(calm_response_input(1.0, 0.0));
    assert_eq!(micro.strong_boost_frames, 0);
    assert_eq!(micro.sun_response, 0.0);
    assert!((micro.screen_temporal_alpha - BASE_SCREEN_TEMPORAL_ALPHA).abs() < 1e-6);

    let mut jump_with_bake = calm_response_input(90.0, 0.0);
    jump_with_bake.env_bake = true;
    jump_with_bake.env_bake_sun_only = true;
    jump_with_bake.env_bake_delta = 1.0;
    let jump = st.step(jump_with_bake);
    assert_eq!(jump.strong_boost_frames, 0);
    assert_eq!(jump.sun_response, 0.0);
    assert_eq!(jump.scene_response, 0.0);

    // 室内局部光源变动仍必须立即触发强加速收敛
    let mut local_light = calm_response_input(90.0, 0.0);
    local_light.light_static = false;
    let lit = st.step(local_light);
    assert_eq!(lit.strong_boost_frames, STRONG_BOOST_FRAMES);
    assert!((lit.scene_response - 1.0).abs() < 1e-6);
}

#[test]
fn streaming_texture_is_zero_boost_and_streaming_geometry_is_gentle() {
    let mut st = GiResponseState::default();
    let _ = st.step(calm_response_input(30.0, 1.0));

    // 纯贴图流送（geometry_clean = true, streaming_active = true）零重置
    let mut tex_stream = calm_response_input(30.0, 1.0);
    tex_stream.streaming_active = true;
    let tex_out = st.step(tex_stream);
    assert_eq!(tex_out.strong_boost_frames, 0);
    assert_eq!(tex_out.scene_response, 0.0);
    assert!((tex_out.screen_temporal_alpha - BASE_SCREEN_TEMPORAL_ALPHA).abs() < 1e-6);

    // 流式几何进场（geometry_clean = false, streaming_active = true）仅温和响应 0.15，不触发 16 帧核爆
    let mut geo_stream = calm_response_input(30.0, 1.0);
    geo_stream.geometry_clean = false;
    geo_stream.streaming_active = true;
    let geo_out = st.step(geo_stream);
    assert_eq!(geo_out.strong_boost_frames, 0);
    assert!((geo_out.scene_response - 0.15).abs() < 1e-6);
    assert!(geo_out.screen_temporal_alpha < 0.29);

    // 少量物体纯变换位移（model_only_small_move = true）仅温和响应 0.25，不触发全屏 16 帧核爆闪烁
    let mut st_move = GiResponseState::default();
    let _ = st_move.step(calm_response_input(30.0, 1.0));
    let mut small_move = calm_response_input(30.0, 1.0);
    small_move.geometry_clean = false;
    small_move.model_only_small_move = true;
    let move_out = st_move.step(small_move);
    assert_eq!(move_out.strong_boost_frames, 0);
    assert!((move_out.scene_response - 0.25).abs() < 1e-6);
    assert!(move_out.screen_temporal_alpha < 0.30);
}

#[test]
fn relative_variance_formula_is_scale_invariant_across_indoor_and_outdoor() {
    let rel_var = |mean: f32, sample: f32| -> f32 {
        let scale = mean.abs().max(sample.abs()).max(0.25);
        let diff = (sample - mean) / scale;
        (diff * diff).clamp(0.0, 16.0)
    };
    let indoor = rel_var(10.0, 12.5);
    let outdoor = rel_var(100_000.0, 125_000.0);
    assert!((indoor - outdoor).abs() < 1e-6);
    assert!(outdoor < 1.0, "户外 10 万 lx 相对方差不应饱和: {outdoor}");
}

#[test]
fn high_relative_variance_blocks_premature_freeze_until_settled_or_capped() {
    let mut s = GiGateState::default();
    let mut sig = still_signals();
    sig.variance_mean = 2.5;
    prime(&mut s);
    for i in 1..=(STATIC_FRAMES_TO_FREEZE + 10) {
        let snap = step_gi_gate(&mut s, GiGateConfig::default(), sig, true, true, false, i);
        assert!(!snap.frozen, "高方差（2.5 > {FREEZE_MAX_VARIANCE}）在帧 {i} 不应过早冻结");
    }

    // 方差回落到门限以下后立刻允许冻结
    sig.variance_mean = FREEZE_MAX_VARIANCE;
    let settled = step_gi_gate(&mut s, GiGateConfig::default(), sig, true, true, false, 100);
    assert!(settled.frozen && settled.converged);

    // 即使方差一直偏高，达到 MAX_STATIC_FRAMES_FORCE_FREEZE 后也必须兜底放行冻结
    let mut capped = GiGateState::default();
    sig.variance_mean = 4.0;
    prime(&mut capped);
    for i in 1..MAX_STATIC_FRAMES_FORCE_FREEZE {
        let snap = step_gi_gate(&mut capped, GiGateConfig::default(), sig, true, true, false, i);
        assert!(!snap.frozen, "帧 {i} 尚未达强制冻结上限");
    }
    let forced = step_gi_gate(
        &mut capped,
        GiGateConfig::default(),
        sig,
        true,
        true,
        false,
        MAX_STATIC_FRAMES_FORCE_FREEZE,
    );
    assert!(forced.frozen, "达到 MAX_STATIC_FRAMES_FORCE_FREEZE 应兜底进入冻结");

    // 跨明暗边界体素导致收敛比稳在 0.85（< 0.95 且 >= 0.50）时，达兜底帧数应放行冻结；
    // 而收敛比低于 0.50（估算未就绪/异常态）即使超限也不得误冻。
    let mut boundary_static = GiGateState::default();
    let mut boundary_sig = still_signals();
    boundary_sig.converged_ratio = 0.85;
    prime(&mut boundary_static);
    for i in 1..MAX_STATIC_FRAMES_FORCE_FREEZE {
        let snap = step_gi_gate(&mut boundary_static, GiGateConfig::default(), boundary_sig, true, true, false, i);
        assert!(!snap.frozen);
    }
    assert!(
        step_gi_gate(
            &mut boundary_static,
            GiGateConfig::default(),
            boundary_sig,
            true,
            true,
            false,
            MAX_STATIC_FRAMES_FORCE_FREEZE,
        )
        .frozen
    );

    let mut broken_static = GiGateState::default();
    let mut broken_sig = still_signals();
    broken_sig.converged_ratio = 0.30;
    prime(&mut broken_static);
    for i in 1..=(MAX_STATIC_FRAMES_FORCE_FREEZE + 10) {
        let snap = step_gi_gate(&mut broken_static, GiGateConfig::default(), broken_sig, true, true, false, i);
        assert!(!snap.frozen, "收敛比低于兜底下限时不得误冻");
    }
}

#[test]
fn dynamic_dirty_box_welford_and_drift_eviction_contracts() {
    let est = include_str!("../../../../../shaders/scene/gi/estimate/estimation.wgsl");
    let ev = include_str!("../../../../../shaders/scene/gi/cache/eviction.wgsl");
    assert!(!est.contains("else if (old_count >= gi.scene_gate.y)"));
    assert!(est.contains("old_count = min(old_count, 8u);"));
    assert!(est.contains("let high_sig_drift = smoothstep(max(0.35, rel_sigma * 2.5)"));
    assert!(est.contains("let rel_var_sample = clamp(max(delta_old * delta_new"));
    assert!(ev.contains("let drift_limit = max(0.15, rel_sigma * ema_sigma_scale * 2.5);"));
    assert!(ev.contains("if (drift <= drift_limit)"));
}
