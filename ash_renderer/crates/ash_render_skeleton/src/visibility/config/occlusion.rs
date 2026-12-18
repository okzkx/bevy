//! Hi-Z 遮挡剔除配置、相机跳变闸门（[`OcclusionGate`]）、统一裁决（[`OcclusionVerdict`]）
//! 与 CPU 参照投屏函数（[`aabb_screen_rect`]）。
//!
//! 统一裁决不变量：[`OcclusionDiagnostics::fallback`] 与 [`SegmentOutcome`] 同源派生自
//! [`OcclusionVerdict`]，杜绝优先级反转导致的面板/帧迹互相矛盾。

use bevy::math::{Quat, Vec3};
use bevy::prelude::Resource;

pub use ash_render_core::core::math::frustum::aabb_screen_rect;
use ash_render_core::stats::prepared::SegmentOutcome;

/// 遮挡开关（egui checkbox 与 BRP `occlusion_set_enabled` 写，帧备料读）。
/// 关 = 不 dispatch，b3 保持视锥纯结果、b6 由 GPU `cmd_fill_buffer` 填全可见。
#[derive(Resource, Clone, Copy, Debug)]
pub struct OcclusionSettings {
    pub enabled: bool,
}

impl Default for OcclusionSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// 遮挡测试 fallback 原因（单帧可叠加，按固定优先级取首个命中）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcclusionFallback {
    /// 开关关闭。
    Disabled,
    /// 视锥剔除关闭（遮挡不独立于视锥开启）。
    CullOff,
    /// 金字塔未就绪（首建/resize 后前 2 帧）。
    PyramidWarmup,
    /// 相机跳变（两帧窗位移 > 0.5 世界单位或旋转 > 15°）。
    CameraJump,
}

impl OcclusionFallback {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::CullOff => "cull_off",
            Self::PyramidWarmup => "pyramid_warmup",
            Self::CameraJump => "camera_jump",
        }
    }
}

/// 遮挡诊断读数（帧备料刷新，egui 面板/BRP 读）。只做计量，不得用它决定画什么。
#[derive(Resource, Default, Clone, Copy, Debug)]
pub struct OcclusionDiagnostics {
    /// 遮挡开关快照。
    pub enabled: bool,
    /// 本帧是否实际 dispatch（`enabled ∧ 视锥开 ∧ bound>0 ∧ 金字塔就绪 ∧ 相机稳定`）。
    pub dispatched: bool,
    /// 未 dispatch 时的 fallback 原因（`dispatched = true` 或空场时为 `None`）。
    pub fallback: Option<OcclusionFallback>,
    /// dispatch 上界（实例槽 bump bound）。
    pub bound: u32,
    /// 遮挡判可见数（b6 = 1 的在场行；b6 只看遮挡，不含视锥结果）。
    pub occlusion_visible_count: u32,
    /// 参与统计的行数（= 本帧 DrawList 可绘行数）。
    pub rows_compared: usize,
    /// 读数所属帧槽。
    pub marks_frame: usize,
}

/// 遮挡 fallback 的相机历史（跨帧保持）：跳变判定用"当前 vs 两帧前"——遮挡读的金字塔
/// 正是两帧前的深度。连续缓慢环绕不触发，仅离散跳变或相机缺席时让路。
#[derive(Default, Clone, Copy, Debug)]
pub struct OcclusionGate {
    prev: Option<(Vec3, Quat)>,
    prev_prev: Option<(Vec3, Quat)>,
}

impl OcclusionGate {
    /// 推入本帧机位并返回"相对两帧前是否跳变"（历史不足 = 未就绪 = 视同跳变）。
    pub fn push(&mut self, now: Option<(Vec3, Quat)>) -> bool {
        let jump = match (self.prev_prev, now) {
            (Some((p0, r0)), Some((p1, r1))) => {
                (p1 - p0).length() > 0.5 // 世界单位
                    || Quat::angle_between(r0, r1) > 15f32.to_radians()
            }
            _ => true,
        };
        self.prev_prev = self.prev.take();
        self.prev = now;
        jump
    }
}

/// 遮挡 dispatch 唯一裁决真源：同时产出 fallback 原因与 [`SegmentOutcome`]，保证两者
/// 优先级完全一致（`Disabled > CullOff > 空场 > PyramidWarmup > CameraJump > Dispatch`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcclusionVerdict {
    Dispatch,
    /// 跳过 dispatch；`None` 表示空场（无可判行，不算异常 fallback）。
    Skip(Option<OcclusionFallback>),
}

impl OcclusionVerdict {
    #[must_use]
    pub fn judge(
        enabled: bool,
        cull_enabled: bool,
        bound: u32,
        pyramid_ready: bool,
        camera_jumped: bool,
    ) -> Self {
        if !enabled {
            Self::Skip(Some(OcclusionFallback::Disabled))
        } else if !cull_enabled {
            Self::Skip(Some(OcclusionFallback::CullOff))
        } else if bound == 0 {
            Self::Skip(None)
        } else if !pyramid_ready {
            Self::Skip(Some(OcclusionFallback::PyramidWarmup))
        } else if camera_jumped {
            Self::Skip(Some(OcclusionFallback::CameraJump))
        } else {
            Self::Dispatch
        }
    }

    #[must_use]
    pub fn fallback(self) -> Option<OcclusionFallback> {
        match self {
            Self::Dispatch => None,
            Self::Skip(reason) => reason,
        }
    }

    #[must_use]
    pub fn trace_outcome(self) -> SegmentOutcome {
        match self {
            Self::Dispatch => SegmentOutcome::Recorded,
            Self::Skip(Some(OcclusionFallback::Disabled)) => {
                SegmentOutcome::Disabled("OcclusionSettings.enabled=false")
            }
            Self::Skip(Some(OcclusionFallback::CullOff)) => {
                SegmentOutcome::AutoSkipped("视锥剔除关（CullOff）")
            }
            Self::Skip(None) => SegmentOutcome::AutoSkipped("空场"),
            Self::Skip(Some(OcclusionFallback::PyramidWarmup)) => {
                SegmentOutcome::AutoSkipped("Hi-Z 金字塔预热")
            }
            Self::Skip(Some(OcclusionFallback::CameraJump)) => {
                SegmentOutcome::AutoSkipped("相机跳变 / 历史不足")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::math::{Mat4, Quat, Vec3};

    use super::{aabb_screen_rect, OcclusionFallback, OcclusionGate, OcclusionVerdict};
    use ash_render_core::stats::prepared::SegmentOutcome;

    /// 比较"本帧 vs 两帧前"，阈值作用于两帧累计量：历史不足、累计微动超阈、单帧大跳都触发，静止不触发。
    #[test]
    fn occlusion_gate_jump_thresholds() {
        let mut gate = OcclusionGate::default();
        let p0 = Vec3::new(4.0, 2.0, 6.0);
        let r0 = Quat::IDENTITY;
        assert!(gate.push(Some((p0, r0))), "无历史");
        assert!(gate.push(Some((p0, r0))), "只有一帧历史");
        assert!(!gate.push(Some((p0, r0))), "静止两帧 = 稳定");
        assert!(!gate.push(Some((p0 + Vec3::new(0.3, 0.0, 0.0), r0))));
        assert!(gate.push(Some((p0 + Vec3::new(0.6, 0.0, 0.0), r0))));
        assert!(gate.push(Some((p0 + Vec3::new(2.0, 0.0, 0.0), r0))));
        assert!(gate.push(Some((p0, Quat::from_rotation_y(16f32.to_radians())))));
        assert!(gate.push(Some((p0, Quat::from_rotation_y(16f32.to_radians())))));
        assert!(!gate.push(Some((p0, Quat::from_rotation_y(16f32.to_radians())))));
        assert!(!gate.push(Some((p0, Quat::from_rotation_y(14f32.to_radians())))));
        assert!(gate.push(None));
    }

    /// 统一裁决与 FrameTrace 优先级必须一致：预热期同时发生相机跳变时两者都报 PyramidWarmup。
    #[test]
    fn occlusion_verdict_and_trace_outcome_share_priority() {
        // 同时命中 !pyramid_ready && camera_jumped：旧代码 fallback 报 PyramidWarmup 而 trace 报 CameraJump。
        let both = OcclusionVerdict::judge(true, true, 10, false, true);
        assert_eq!(both.fallback(), Some(OcclusionFallback::PyramidWarmup));
        assert_eq!(
            both.trace_outcome(),
            SegmentOutcome::AutoSkipped("Hi-Z 金字塔预热")
        );

        let jump_only = OcclusionVerdict::judge(true, true, 10, true, true);
        assert_eq!(jump_only.fallback(), Some(OcclusionFallback::CameraJump));
        assert_eq!(
            jump_only.trace_outcome(),
            SegmentOutcome::AutoSkipped("相机跳变 / 历史不足")
        );

        let empty = OcclusionVerdict::judge(true, true, 0, false, true);
        assert_eq!(empty.fallback(), None);
        assert_eq!(empty.trace_outcome(), SegmentOutcome::AutoSkipped("空场"));

        let cull_off = OcclusionVerdict::judge(true, false, 0, false, true);
        assert_eq!(cull_off.fallback(), Some(OcclusionFallback::CullOff));
        assert_eq!(
            cull_off.trace_outcome(),
            SegmentOutcome::AutoSkipped("视锥剔除关（CullOff）")
        );

        let disabled = OcclusionVerdict::judge(false, false, 0, false, true);
        assert_eq!(disabled.fallback(), Some(OcclusionFallback::Disabled));
        assert_eq!(
            disabled.trace_outcome(),
            SegmentOutcome::Disabled("OcclusionSettings.enabled=false")
        );

        let dispatch = OcclusionVerdict::judge(true, true, 10, true, false);
        assert_eq!(dispatch.fallback(), None);
        assert_eq!(dispatch.trace_outcome(), SegmentOutcome::Recorded);
    }

    /// 投屏参照与视锥语义联动：正交相机下盒 [-1,1]³ 投满屏中央；相机背后 w≤0 返回 None。
    #[test]
    fn screen_rect_projection() {
        let view = Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0));
        let ortho = Mat4::from_cols_array(&[
            0.5, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 1.0, 1.0,
        ]);
        let vp = ortho * view;
        let screen = [1280.0, 720.0];
        let (min, max, depth) = aabb_screen_rect(&vp, &Mat4::IDENTITY, [-1.0; 3], [1.0; 3], screen)
            .expect("正交全在相机前");
        assert!((min.x - 320.0).abs() < 1.0 && (max.x - 960.0).abs() < 1.0);
        assert!((min.y - 180.0).abs() < 1.0 && (max.y - 540.0).abs() < 1.0);
        assert!((depth - 0.8).abs() < 1e-5);
        let persp = Mat4::from_cols_array(&[
            0.5, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.1, 1.0, 0.0, 0.0, 0.0, 0.0,
        ]);
        let behind = Mat4::from_translation(Vec3::new(0.0, 0.0, -10.0));
        assert!(aabb_screen_rect(&(persp * view), &behind, [-1.0; 3], [1.0; 3], screen).is_none());
    }
}
