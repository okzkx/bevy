//! 阴影两级缓存与错帧调度器 + 帧级录制束：
//! - 全静态跳过：相机、太阳、场景、配置均未变且未强制更新时 `dirty_mask = 0`（零剔除、零深度绘制、零屏障）。
//! - 动态远级联外扩缓存与错帧轮转：c0 每帧更新；c1..c3 越过外扩裕量立即刷新，否则每帧至多轮转 1 个超期远级联。
//! - 太阳转动、场景动态脏或 `force_update` 时全 4 级联即时刷新（零滞后残影）。

use ash::{vk, Device};
use bevy::math::Vec3;

use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::device::barrier::ImageBarrier;
use crate::render::stats::perf_ledger::{FrameMark, TimestampPoint};

use super::super::config::{CascadeFit, ShadowCascades, ShadowQualityPreset, SHADOW_CASCADES};
use super::super::resources::SHADOW_ARRAY_LAYERS;
use super::cull_build::ShadowBuildDraw;
use super::depth_pass::ShadowWriteDraw;
use super::screen_shadow::ScreenShadowDraw;

/// 调度器缓存统计快照（供 `shadow_stats` 与 egui 诊断页展示）。
#[derive(Clone, Copy, Debug, Default)]
pub struct ShadowCacheStats {
    pub total_frames: u64,
    pub static_skipped_frames: u64,
    pub cascade_updates: [u64; SHADOW_CASCADES],
    pub cascade_skips: [u64; SHADOW_CASCADES],
    pub last_dirty_mask: u8,
}

#[derive(Clone, Copy)]
struct CachedCascade {
    fit: CascadeFit,
    age_frames: u32,
}

/// 跨帧阴影缓存调度状态机（住 `ShadowGpu`，随帧推进）。
#[derive(Default)]
pub struct ShadowCacheState {
    cached: [Option<CachedCascade>; SHADOW_CASCADES],
    splits: [f32; SHADOW_CASCADES],
    last_cam_pos: Vec3,
    last_cam_forward: Vec3,
    last_dir_to_light: Vec3,
    last_fov: f32,
    last_aspect: f32,
    last_settings_key: u64,
    stats: ShadowCacheStats,
}

/// 调度器单帧输入信号。
pub struct ShadowScheduleInput<'a> {
    pub enabled: bool,
    pub force_update: bool,
    pub scene_clean: bool,
    pub count: u32,
    pub cam_pos: Vec3,
    pub cam_forward: Vec3,
    pub dir_to_light: Vec3,
    pub fov: f32,
    pub aspect: f32,
    pub settings_key: u64,
    pub preset: ShadowQualityPreset,
    pub fresh: &'a ShadowCascades,
}

/// 调度器输出：本帧实际脏级联掩码与最终写入 UBO 的四级联拟合数据。
pub struct ShadowScheduleDecision {
    pub dirty_mask: u8,
    pub effective: [CascadeFit; SHADOW_CASCADES],
    pub splits: [f32; SHADOW_CASCADES],
    pub static_skipped: bool,
}

impl ShadowCacheState {
    /// 主动清空全部级联缓存（如质量档位/深度图重建后）。
    pub fn invalidate(&mut self) {
        self.cached = [None; SHADOW_CASCADES];
    }

    #[must_use]
    pub fn stats(&self) -> ShadowCacheStats {
        self.stats
    }

    /// 推进一帧调度：判定哪些级联需要重绘、哪些复用缓存拟合矩阵。
    pub fn schedule(&mut self, input: &ShadowScheduleInput<'_>) -> ShadowScheduleDecision {
        self.stats.total_frames += 1;

        if !input.enabled || input.count == 0 {
            if !input.enabled {
                // 阴影关闭期间清空缓存，确保重开首帧立即全量刷新
                self.cached = [None; SHADOW_CASCADES];
            }
            self.stats.last_dirty_mask = 0;
            return ShadowScheduleDecision {
                dirty_mask: 0,
                effective: input.fresh.cascades,
                splits: input.fresh.splits,
                static_skipped: false,
            };
        }

        let all_valid = self.cached.iter().all(Option::is_some);
        let sun_changed = self.last_dir_to_light.length_squared() < 1e-6
            || input.dir_to_light.normalize_or_zero().dot(self.last_dir_to_light) < 0.999_999;
        let settings_changed = input.settings_key != self.last_settings_key;
        let proj_changed = (input.fov - self.last_fov).abs() > 1e-5
            || (input.aspect - self.last_aspect).abs() > 1e-5;
        let full_invalidate = input.force_update
            || !all_valid
            || sun_changed
            || !input.scene_clean
            || settings_changed
            || proj_changed;

        let cam_static = !full_invalidate
            && (input.cam_pos - self.last_cam_pos).length_squared() < 1e-10
            && input.cam_forward.dot(self.last_cam_forward) > 0.999_999_5;

        let mut dirty_mask = 0u8;
        let mut static_skipped = false;

        if full_invalidate {
            dirty_mask = (1u8 << SHADOW_CASCADES) - 1;
        } else if cam_static {
            // 全静态帧：零剔除、零光栅化、零屏障
            dirty_mask = 0;
            static_skipped = true;
            self.stats.static_skipped_frames += 1;
        } else {
            // 动态相机移动：c0 恒刷新；c1..c3 越过安全裕量必刷，否则每帧至多轮转 1 个超期远级联
            dirty_mask |= 1u8 << 0;
            let mut best_overdue: Option<(usize, f32)> = None;
            for c in 1..SHADOW_CASCADES {
                let Some(prev) = self.cached[c] else {
                    dirty_mask |= 1u8 << c;
                    continue;
                };
                let [fx, fy, fz] = input.fresh.slice_centers_light[c];
                let dx = fx - prev.fit.light_center_xy[0];
                let dy = fy - prev.fit.light_center_xy[1];
                let dz = (fz - prev.fit.light_z).abs();
                let xy_drift = (dx * dx + dy * dy).sqrt();
                let margin_exceeded =
                    xy_drift > prev.fit.safe_radius || dz > prev.fit.safe_radius.max(4.0);
                if margin_exceeded {
                    dirty_mask |= 1u8 << c;
                } else {
                    let period = input.preset.refresh_periods[c].max(1);
                    if prev.age_frames + 1 >= period {
                        let score = (prev.age_frames + 1) as f32 / period as f32;
                        if best_overdue.is_none_or(|(_, s)| score > s) {
                            best_overdue = Some((c, score));
                        }
                    }
                }
            }
            if let Some((c, _)) = best_overdue {
                dirty_mask |= 1u8 << c;
            }
        }

        let mut effective = input.fresh.cascades;
        for (c, slot) in self.cached.iter_mut().enumerate() {
            if (dirty_mask & (1u8 << c)) != 0 {
                let fit = input.fresh.cascades[c];
                *slot = Some(CachedCascade { fit, age_frames: 0 });
                effective[c] = fit;
                self.stats.cascade_updates[c] += 1;
            } else if let Some(prev) = slot {
                prev.age_frames = prev.age_frames.saturating_add(1);
                effective[c] = prev.fit;
                self.stats.cascade_skips[c] += 1;
            }
        }

        self.splits = input.fresh.splits;
        self.last_cam_pos = input.cam_pos;
        self.last_cam_forward = input.cam_forward;
        self.last_dir_to_light = input.dir_to_light.normalize_or_zero();
        self.last_fov = input.fov;
        self.last_aspect = input.aspect;
        self.last_settings_key = input.settings_key;
        self.stats.last_dirty_mask = dirty_mask;

        ShadowScheduleDecision {
            dirty_mask,
            effective,
            splits: self.splits,
            static_skipped,
        }
    }
}

/// 一帧 shadow 的录制输入束。
pub struct ShadowFrameDraw {
    /// 命令组装 + depth pass（关闭/空场/全静态跳过为 None）。
    pub passes: Option<ShadowPasses>,
    /// ④.65 独立全屏屏幕阴影遮罩（+ 可选双边去噪）；关闭或空场为 None（零命令零屏障）。
    pub screen_shadow: Option<ScreenShadowDraw>,
    /// shadow 描述符集（ScreenShadow、透明前向与合成调试视图消费）。
    pub set: DescSet,
    /// 合成 pass set7 绑定的屏幕阴影遮罩集（raw / final / 关档 1×1 白 dummy）。
    pub composite_mask_set: DescSet,
    /// 5 层阴影深度数组句柄（layer 0/1 = 双缓冲 c0，layer 2..4 = 持久 c1..c3）。
    pub depth_array_image: vk::Image,
    /// 本帧 c0 使用的深度数组层号（0 或 1）。
    pub c0_layer: u32,
    /// 首次需要从 `UNDEFINED` 转入 `SHADER_READ_ONLY_OPTIMAL` 的深度数组层掩码（bit 0..4）。
    pub init_mask: u8,
}

/// 同门的两段：② 命令组装 dispatch 与 ③ 逐级联 depth 绘制。
pub struct ShadowPasses {
    pub build: ShadowBuildDraw,
    pub write: ShadowWriteDraw,
}

impl ShadowFrameDraw {
    /// ② 段：shadow 命令组装（跳过时不录）。
    pub fn record_build(&self, device: &Device, cb: vk::CommandBuffer, instance_set: DescSet) {
        if let Some(passes) = &self.passes {
            passes.build.record(device, cb, instance_set, self.set);
        }
    }

    /// ③ 段：按深度数组单层粒度执行布局迁移与绘制；
    /// - c0 双缓冲层（layer 0/1）用 `TOP_OF_PIPE`，零跨帧 WAR 停顿；
    /// - 持久层 c1..c3（layer 2..4）仅脏层执行 `FRAGMENT_SHADER` WAR 迁移，干净层零屏障零写入；
    /// - 未初始化的闲置层一次性 `UNDEFINED → SHADER_READ_ONLY_OPTIMAL`。
    pub(crate) fn record_depth(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        mark: &FrameMark<'_>,
    ) {
        let dirty_mask = self.passes.as_ref().map_or(0u8, |p| p.write.dirty_mask);
        let mut write_layer_mask = 0u8;
        if (dirty_mask & (1u8 << 0)) != 0 {
            write_layer_mask |= 1u8 << self.c0_layer;
        }
        for c in 1..SHADOW_CASCADES {
            if (dirty_mask & (1u8 << c)) != 0 {
                write_layer_mask |= 1u8 << (c + 1);
            }
        }
        unsafe {
            for layer in 0..SHADOW_ARRAY_LAYERS {
                let bit = 1u8 << layer;
                if (write_layer_mask & bit) != 0 {
                    // c0 双缓冲层已由帧槽 fence + ping-pong 保护，无需等上一帧 FRAGMENT_SHADER；
                    // 首次初始化层同样 TOP_OF_PIPE 进场。
                    let src_stage = if layer < 2 || (self.init_mask & bit) != 0 {
                        vk::PipelineStageFlags::TOP_OF_PIPE
                    } else {
                        vk::PipelineStageFlags::FRAGMENT_SHADER
                    };
                    ImageBarrier::discard_to_depth_attachment(self.depth_array_image, src_stage)
                        .with_range(0, 1, layer as u32, 1)
                        .record(device, cb);
                } else if (self.init_mask & bit) != 0 {
                    ImageBarrier::transition(
                        self.depth_array_image,
                        vk::ImageAspectFlags::DEPTH,
                        (
                            vk::ImageLayout::UNDEFINED,
                            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        ),
                        (
                            vk::PipelineStageFlags::TOP_OF_PIPE,
                            vk::PipelineStageFlags::FRAGMENT_SHADER,
                        ),
                        (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ),
                    )
                    .with_range(0, 1, layer as u32, 1)
                    .record(device, cb);
                }
            }
            if let Some(passes) = &self.passes {
                passes.write.record(device, cb, self.set, mark);
            } else {
                mark.mark(TimestampPoint::ShadowC0);
                mark.mark(TimestampPoint::ShadowC1);
                mark.mark(TimestampPoint::ShadowC2);
            }
            for layer in 0..SHADOW_ARRAY_LAYERS {
                if (write_layer_mask & (1u8 << layer)) != 0 {
                    ImageBarrier::depth_attachment_to_sampled(self.depth_array_image)
                        .with_range(0, 1, layer as u32, 1)
                        .record(device, cb);
                }
            }
        }
    }

    /// ④.65 段：独立全分辨率 ScreenShadow（+ 可选双边去噪），在 SSAO 之后、合成之前执行。
    pub(crate) fn record_screen_shadow(&self, device: &Device, cb: vk::CommandBuffer) {
        if let Some(screen) = &self.screen_shadow {
            screen.record(device, cb);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::passes::shadow::config::{cascade_matrices, ShadowCascadeInput, ShadowQuality};

    fn fit_at(pos: Vec3, light: Vec3) -> ShadowCascades {
        let preset = ShadowQualityPreset::for_tier(ShadowQuality::Medium);
        cascade_matrices(&ShadowCascadeInput {
            camera_pos: pos,
            camera_forward: Vec3::NEG_Z,
            near: 0.1,
            fov: 1.0,
            aspect_ratio: 16.0 / 9.0,
            dir_to_light: light,
            scene_aabb: Some((Vec3::splat(-150.0), Vec3::splat(150.0))),
            shadow_distance: preset.shadow_distance,
            cascade_margins: preset.cascade_margins,
            map_sizes: [1536; 4],
            depth_clamp_enabled: true,
        })
    }

    #[test]
    fn static_frames_skip_and_dynamic_staggers_far_cascades() {
        let mut sched = ShadowCacheState::default();
        let preset = ShadowQualityPreset::for_tier(ShadowQuality::Medium);
        let light = Vec3::new(0.4, 0.8, 0.3).normalize();
        let fresh0 = fit_at(Vec3::ZERO, light);

        // 首帧全量刷新
        let d0 = sched.schedule(&ShadowScheduleInput {
            enabled: true,
            force_update: false,
            scene_clean: true,
            count: 100,
            cam_pos: Vec3::ZERO,
            cam_forward: Vec3::NEG_Z,
            dir_to_light: light,
            fov: 1.0,
            aspect: 16.0 / 9.0,
            settings_key: 1,
            preset,
            fresh: &fresh0,
        });
        assert_eq!(d0.dirty_mask, 0b1111);
        assert!(!d0.static_skipped);

        // 次帧完全静止 → 全静态跳过
        let d1 = sched.schedule(&ShadowScheduleInput {
            enabled: true,
            force_update: false,
            scene_clean: true,
            count: 100,
            cam_pos: Vec3::ZERO,
            cam_forward: Vec3::NEG_Z,
            dir_to_light: light,
            fov: 1.0,
            aspect: 16.0 / 9.0,
            settings_key: 1,
            preset,
            fresh: &fresh0,
        });
        assert_eq!(d1.dirty_mask, 0);
        assert!(d1.static_skipped);

        // 轻微移动相机 → 仅刷新 c0（远级联仍在安全裕量内）
        let fresh_move = fit_at(Vec3::new(0.1, 0.0, 0.0), light);
        let d2 = sched.schedule(&ShadowScheduleInput {
            enabled: true,
            force_update: false,
            scene_clean: true,
            count: 100,
            cam_pos: Vec3::new(0.1, 0.0, 0.0),
            cam_forward: Vec3::NEG_Z,
            dir_to_light: light,
            fov: 1.0,
            aspect: 16.0 / 9.0,
            settings_key: 1,
            preset,
            fresh: &fresh_move,
        });
        assert_eq!(d2.dirty_mask & 1, 1);
        assert!(d2.dirty_mask.count_ones() <= 2);

        // 太阳转动 → 立即全量刷新
        let light2 = Vec3::new(0.5, 0.7, 0.3).normalize();
        let fresh_sun = fit_at(Vec3::new(0.1, 0.0, 0.0), light2);
        let d3 = sched.schedule(&ShadowScheduleInput {
            enabled: true,
            force_update: false,
            scene_clean: true,
            count: 100,
            cam_pos: Vec3::new(0.1, 0.0, 0.0),
            cam_forward: Vec3::NEG_Z,
            dir_to_light: light2,
            fov: 1.0,
            aspect: 16.0 / 9.0,
            settings_key: 1,
            preset,
            fresh: &fresh_sun,
        });
        assert_eq!(d3.dirty_mask, 0b1111);

        // force_update → 始终全量刷新
        let d4 = sched.schedule(&ShadowScheduleInput {
            enabled: true,
            force_update: true,
            scene_clean: true,
            count: 100,
            cam_pos: Vec3::new(0.1, 0.0, 0.0),
            cam_forward: Vec3::NEG_Z,
            dir_to_light: light2,
            fov: 1.0,
            aspect: 16.0 / 9.0,
            settings_key: 1,
            preset,
            fresh: &fresh_sun,
        });
        assert_eq!(d4.dirty_mask, 0b1111);
    }
}
