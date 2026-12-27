//! GI 帧调度编排契约单测（从 `scheduler.rs` 分离保持单文件精炼）。

use super::*;

#[test]
fn scgi_consumer_requires_current_frame_upsample_or_valid_frozen_history() {
    assert!(!scgi_consumer_enabled(false, false, false));
    assert!(!scgi_consumer_enabled(false, true, false));
    assert!(!scgi_consumer_enabled(true, false, false));
    assert!(scgi_consumer_enabled(true, true, false));
    assert!(scgi_consumer_enabled(true, false, true));
    assert!(scgi_consumer_enabled(true, true, true));
    assert!(!scgi_consumer_enabled(false, false, true));
}

#[test]
fn ensure_runs_before_gate_and_re_enable_clears_history() {
    let src = include_str!("scheduler.rs");
    let ensure_pos = src.find("scgi.ensure(req.ctx, req.extent)?;").unwrap();
    let gate_pos = src.find("step_gi_gate(").unwrap();
    assert!(ensure_pos < gate_pos, "scgi.ensure 必须早于 step_gi_gate");
    assert!(src.contains("scgi.reset_history();"));
    assert!(src.contains("state.gate.world_settled = false;"));
}

#[test]
fn freeze_gate_does_not_mask_sun_or_env_changes_when_camera_is_indoors() {
    let src = include_str!("scheduler.rs");
    assert!(!src.contains("enclosed_indoor"));
    assert!(src.contains("let gate_env_bake = req.env_bake;"));
    assert!(src.contains("let effective_ambient = if req.ibl_summary.0 != 0"));
}
