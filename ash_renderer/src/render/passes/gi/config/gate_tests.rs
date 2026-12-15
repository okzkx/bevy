//! 门控状态机单元测试（从 `gate.rs` 分离保持单文件精炼）。

use super::*;
use crate::render::passes::gi::config::GiQuality;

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
        ),
        env_bake: false,
        settings_key: GiSettingsKey::new(&still_settings()),
        force_update: false,
        active_patches: 1000,
        converged_ratio: 0.99,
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
                signals.env_key = GiEnvKey::new([0.0, -1.0, 0.0, 0.0], [1.0; 4], [0.1; 4]);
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
    let a = GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1; 4]);
    let b = GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0, 1.0, 1.0, 2.0], [0.1; 4]);
    assert_ne!(a, b);
}
