//! 环境光照烘焙计划、穷尽字段脏哈希与捕获节流账本。

use std::time::Instant;

use bevy::math::ops;

use crate::sky::SkySettings;

/// 两次捕获的最小间隔（秒）：太阳连续微调时按约 30 Hz 平滑同步天空 IBL，消除 100 ms 滞后回马枪。
pub(crate) const MIN_CAPTURE_INTERVAL_SECS: f32 = 0.033;
/// 太阳变化超过该归一化幅度时旁路节流立即重烘（对应约 >=3.75° 夹角或 >=10% 亮度变化）。
const THROTTLE_BYPASS_SUN_DELTA: f32 = 0.25;
/// 捕获 hash 里相机海拔的量化步长（米）：地面漫游永不触发重烘，飞行按需。
const ALTITUDE_HASH_STEP: f32 = 100.0;

/// 烘焙计划（`draw_frame` 判定，`record_frame` 在 ② 段消费）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IblBakePlan {
    /// 首次使用：cubemap/DFG LUT 布局初始化 + SH/stats/probe 缓冲清零（一辈子一次）。
    pub init: bool,
    /// 重烘：捕获 mip0 → SH 投影/归约/自检 → GlobalProbe → 预滤波 mip1..8。
    pub capture: bool,
    /// 生成 DFG LUT（只做一次；与首次 capture 同帧）。
    pub dfg: bool,
    /// 本次计划烘焙的天空参数 hash（仅 `capture == true` 时有效）。
    pub hash: Option<u64>,
    /// 本次计划烘焙的非太阳天空参数 hash（用于判定是否仅为太阳方向/颜色变动）。
    pub non_sun_hash: Option<u64>,
    /// 本次计划对应的太阳方向与物理亮度（供提交后落账）。
    pub sun_dir: [f32; 3],
    pub sun_luma: f32,
    /// 本次重烘是否仅由太阳方向/颜色变化引起（供 GI 协同避免二次 16 帧全屏重置）。
    pub sun_only_change: bool,
    /// 本次重烘相对上次已提交捕获的太阳变化归一化幅度（`[0.0, 1.0]`）。
    pub sun_change_delta: f32,
}

impl IblBakePlan {
    /// 本帧是否要录任何东西（false = 整段跳过，零 barrier）。
    #[must_use]
    pub fn is_empty(self) -> bool {
        !self.init && !self.capture && !self.dfg
    }
}

/// 烘焙判定的输入快照（`draw_frame` 从 SkySettings / 灯光 / 相机海拔取，
/// 免得本模块反向依赖 driver 层的 `FrameLight`）。
pub struct IblBakeInput<'a> {
    pub sky: &'a SkySettings,
    pub dir_to_light: [f32; 4],
    pub light_color: [f32; 4],
    /// 相机世界海拔（物理天空以 `camera_pos.y` 当海拔；按 100 m 量化入 hash）。
    pub altitude: f32,
    /// `ibl_enabled`：关 = 不捕获（但布局初始化仍会补一次）。
    pub enabled: bool,
}

/// 烘焙账本：全部字段只进诊断与节流，不驱动画面。
#[derive(Default)]
pub(crate) struct BakeState {
    /// 布局初始化是否已提交。
    pub(crate) initialized: bool,
    /// 最近一次已提交捕获的 hash（None = 从未捕获；与当前 hash 不等即脏）。
    pub(crate) captured_hash: Option<u64>,
    /// 最近一次已提交捕获的非太阳天空参数 hash。
    pub(crate) captured_non_sun_hash: Option<u64>,
    /// 最近一次已提交捕获的太阳方向与物理亮度。
    pub(crate) captured_sun_dir: Option<[f32; 3]>,
    pub(crate) captured_sun_luma: Option<f32>,
    /// 最近一次捕获的墙钟时刻（33 ms 节流）。
    pub(crate) last_capture: Option<Instant>,
    /// DFG LUT 是否已生成（只生成一次）。
    pub(crate) dfg_baked: bool,
    /// 捕获计数与最近 hash（`ibl_stats` 回显）。
    pub(crate) capture_count: u64,
    pub(crate) last_hash: u64,
}

fn sun_luma_rec709(c: [f32; 4]) -> f32 {
    (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]).max(0.0)
}

fn sun_delta_between(
    prev_dir: Option<[f32; 3]>,
    prev_luma: Option<f32>,
    cur_dir: [f32; 3],
    cur_luma: f32,
) -> f32 {
    let (Some(pdir), Some(pluma)) = (prev_dir, prev_luma) else {
        return 1.0;
    };
    let prev_on = pluma > 1e-3;
    let cur_on = cur_luma > 1e-3;
    if prev_on != cur_on {
        return 1.0;
    }
    let mut angle_resp = 0.0f32;
    if prev_on && cur_on {
        let la = (pdir[0] * pdir[0] + pdir[1] * pdir[1] + pdir[2] * pdir[2]).sqrt();
        let lb = (cur_dir[0] * cur_dir[0] + cur_dir[1] * cur_dir[1] + cur_dir[2] * cur_dir[2]).sqrt();
        if la > 1e-6 && lb > 1e-6 {
            let dot = ((pdir[0] * cur_dir[0] + pdir[1] * cur_dir[1] + pdir[2] * cur_dir[2])
                / (la * lb))
                .clamp(-1.0, 1.0);
            let angle_deg = ops::acos(dot).to_degrees();
            if angle_deg >= 0.01 {
                angle_resp = (angle_deg / 15.0).clamp(0.0, 1.0);
            }
        }
    }
    let rel_luma = (cur_luma - pluma).abs() / pluma.max(cur_luma).max(1e-3);
    let luma_resp = (rel_luma / 0.40).clamp(0.0, 1.0);
    angle_resp.max(luma_resp)
}

impl BakeState {
    /// 根据当前状态与输入算本帧烘焙计划（纯判定，不提前落账）。
    pub(crate) fn plan(&self, input: &IblBakeInput<'_>) -> IblBakePlan {
        let init = !self.initialized;
        let sun_dir = [
            input.dir_to_light[0],
            input.dir_to_light[1],
            input.dir_to_light[2],
        ];
        let sun_luma = sun_luma_rec709(input.light_color);
        let dfg_missing = !self.dfg_baked;
        let mut plan = IblBakePlan {
            init,
            capture: false,
            dfg: dfg_missing,
            hash: None,
            non_sun_hash: None,
            sun_dir,
            sun_luma,
            sun_only_change: false,
            sun_change_delta: 0.0,
        };
        if !input.enabled {
            return plan;
        }
        let hash = sky_hash(input);
        let non_sun_hash = sky_non_sun_hash(input);
        let stale = self.captured_hash != Some(hash);
        let non_sun_changed = self.captured_non_sun_hash != Some(non_sun_hash);
        let sun_delta = sun_delta_between(
            self.captured_sun_dir,
            self.captured_sun_luma,
            sun_dir,
            sun_luma,
        );
        let bypass_throttle =
            dfg_missing || non_sun_changed || sun_delta >= THROTTLE_BYPASS_SUN_DELTA;
        let throttled = !bypass_throttle
            && self
                .last_capture
                .is_some_and(|t| t.elapsed().as_secs_f32() < MIN_CAPTURE_INTERVAL_SECS);
        if (stale || dfg_missing) && !throttled {
            plan.capture = true;
            plan.hash = Some(hash);
            plan.non_sun_hash = Some(non_sun_hash);
            plan.sun_only_change =
                !non_sun_changed && !dfg_missing && self.captured_hash.is_some();
            plan.sun_change_delta = sun_delta;
        }
        plan
    }

    /// 帧提交成功后把本次烘焙计划落账。
    pub(crate) fn commit(&mut self, plan: IblBakePlan) {
        if plan.init {
            self.initialized = true;
        }
        if plan.dfg {
            self.dfg_baked = true;
        }
        if plan.capture {
            if let Some(hash) = plan.hash {
                self.captured_hash = Some(hash);
                self.last_hash = hash;
            }
            if let Some(non_sun_hash) = plan.non_sun_hash {
                self.captured_non_sun_hash = Some(non_sun_hash);
            }
            self.captured_sun_dir = Some(plan.sun_dir);
            self.captured_sun_luma = Some(plan.sun_luma);
            self.last_capture = Some(Instant::now());
            self.capture_count += 1;
        }
    }

    /// IBL 着色器热重载后清除缓存哈希与节流计时，强制下一帧立即重烘。
    pub(crate) fn invalidate_for_reload(&mut self, rebuild_dfg: bool) {
        self.captured_hash = None;
        self.captured_non_sun_hash = None;
        self.captured_sun_dir = None;
        self.captured_sun_luma = None;
        self.last_capture = None;
        if rebuild_dfg {
            self.dfg_baked = false;
        }
    }
}

fn fnv1a_f32(h: &mut u64, v: f32) {
    for b in v.to_bits().to_le_bytes() {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// 仅对非太阳天空参数与量化海拔滚动 FNV-1a（穷尽解构 `SkySettings`，排除太阳方向/颜色；
/// `sky_capture.wgsl` 传 `include_sun = false` 不绘太阳盘，故同步排除 `sun_gain` / `sun_radius`）。
pub(crate) fn sky_non_sun_hash(input: &IblBakeInput<'_>) -> u64 {
    let SkySettings {
        enabled: _,
        intensity,
        planet_radius,
        atmosphere_height,
        rayleigh_scattering,
        rayleigh_scale_height,
        mie_scattering,
        mie_scale_height,
        mie_anisotropy,
        ozone_absorption,
        ozone_center,
        ozone_width,
        ground_albedo,
        sun_gain: _,
        sun_radius: _,
        uniform_enabled,
        uniform_radiance,
    } = *input.sky;

    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    fnv1a_f32(&mut h, intensity);
    fnv1a_f32(&mut h, planet_radius);
    fnv1a_f32(&mut h, atmosphere_height);
    for c in rayleigh_scattering {
        fnv1a_f32(&mut h, c);
    }
    fnv1a_f32(&mut h, rayleigh_scale_height);
    fnv1a_f32(&mut h, mie_scattering);
    fnv1a_f32(&mut h, mie_scale_height);
    fnv1a_f32(&mut h, mie_anisotropy);
    for c in ozone_absorption {
        fnv1a_f32(&mut h, c);
    }
    fnv1a_f32(&mut h, ozone_center);
    fnv1a_f32(&mut h, ozone_width);
    for c in ground_albedo {
        fnv1a_f32(&mut h, c);
    }
    fnv1a_f32(&mut h, if uniform_enabled { 1.0 } else { 0.0 });
    for c in uniform_radiance {
        fnv1a_f32(&mut h, c);
    }
    fnv1a_f32(&mut h, (input.altitude / ALTITUDE_HASH_STEP).floor());
    h
}

/// `sky_hash`：把影响捕获结果的输入 f32 位模式首尾相接地滚一遍 FNV-1a。
///
/// 采用**穷尽字段解构**（禁止 `..`）：未来向 [`SkySettings`] 新增任何字段时，
/// 编译器会强制在本函数里明确决定是否纳入哈希，杜绝静音漏算。
pub(crate) fn sky_hash(input: &IblBakeInput<'_>) -> u64 {
    let mut h = sky_non_sun_hash(input);
    for c in input.dir_to_light {
        fnv1a_f32(&mut h, c);
    }
    for c in input.light_color {
        fnv1a_f32(&mut h, c);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_input(sky: &SkySettings) -> IblBakeInput<'_> {
        IblBakeInput {
            sky,
            dir_to_light: [0.0, 1.0, 0.0, 0.0],
            light_color: [1.0, 0.95, 0.9, 1.0],
            altitude: 10.0,
            enabled: true,
        }
    }

    #[test]
    fn sky_hash_reacts_to_every_physical_field_and_quantizes_altitude() {
        let base_sky = SkySettings::default();
        let base = sky_hash(&sample_input(&base_sky));

        // enabled 与太阳圆盘外观（sun_gain / sun_radius，sky_capture 排除太阳盘）不影响烘焙哈希
        let mut s = SkySettings::default();
        s.enabled = !s.enabled;
        assert_eq!(sky_hash(&sample_input(&s)), base);
        let mut sun_disk = SkySettings::default();
        sun_disk.sun_gain += 0.5;
        sun_disk.sun_radius += 0.01;
        assert_eq!(sky_non_sun_hash(&sample_input(&sun_disk)), sky_non_sun_hash(&sample_input(&base_sky)));
        assert_eq!(sky_hash(&sample_input(&sun_disk)), base);

        // 同一 100 m 海拔档内不变，跨 100 m 档即变
        let mut same_bucket = sample_input(&base_sky);
        same_bucket.altitude = 99.5;
        assert_eq!(sky_hash(&same_bucket), base);
        let mut next_bucket = sample_input(&base_sky);
        next_bucket.altitude = 100.5;
        assert_ne!(sky_hash(&next_bucket), base);

        // 逐一扰动每个影响 cubemap 的物理/常量天空字段，均须改变哈希
        let mutators: &[fn(&mut SkySettings)] = &[
            |s| s.intensity += 0.5,
            |s| s.planet_radius += 1000.0,
            |s| s.atmosphere_height += 1000.0,
            |s| s.rayleigh_scattering[0] += 1e-6,
            |s| s.rayleigh_scale_height += 100.0,
            |s| s.mie_scattering += 1e-6,
            |s| s.mie_scale_height += 100.0,
            |s| s.mie_anisotropy -= 0.1,
            |s| s.ozone_absorption[1] += 1e-7,
            |s| s.ozone_center += 1000.0,
            |s| s.ozone_width += 1000.0,
            |s| s.ground_albedo[2] += 0.05,
            |s| s.uniform_enabled = true,
            |s| s.uniform_radiance = [1.0, 2.0, 3.0],
        ];
        for mutate in mutators {
            let mut changed = SkySettings::default();
            mutate(&mut changed);
            assert_ne!(sky_hash(&sample_input(&changed)), base);
        }

        let mut dir_changed = sample_input(&base_sky);
        dir_changed.dir_to_light = [0.5, 0.866, 0.0, 0.0];
        assert_ne!(sky_hash(&dir_changed), base);

        let mut color_changed = sample_input(&base_sky);
        color_changed.light_color = [1.0, 0.5, 0.2, 1.0];
        assert_ne!(sky_hash(&color_changed), base);
    }

    #[test]
    fn bake_state_publishes_only_on_commit() {
        let sky = SkySettings::default();
        let input = sample_input(&sky);
        let mut state = BakeState::default();

        let p1 = state.plan(&input);
        assert!(p1.init && p1.capture && p1.dfg && p1.hash.is_some());
        // 仅 plan 不得提前落账（提交失败/让路帧不留假就绪）
        assert!(!state.initialized);
        assert!(!state.dfg_baked);
        assert_eq!(state.capture_count, 0);

        let p2 = state.plan(&input);
        assert_eq!(p1, p2);

        state.commit(p1);
        assert!(state.initialized);
        assert!(state.dfg_baked);
        assert_eq!(state.capture_count, 1);
        assert_eq!(state.captured_hash, p1.hash);

        let p3 = state.plan(&input);
        assert!(p3.is_empty());

        // ibl_enabled=false 启动时仍须一次性烘焙 DFG LUT（供关闭 IBL 时的 SCGI f_env 使用），不触发天空捕获
        let mut disabled_state = BakeState::default();
        let disabled_input = IblBakeInput {
            enabled: false,
            ..input
        };
        let pd1 = disabled_state.plan(&disabled_input);
        assert!(pd1.init && pd1.dfg && !pd1.capture);
        disabled_state.commit(pd1);
        assert!(disabled_state.plan(&disabled_input).is_empty());
    }

    #[test]
    fn sun_only_change_throttles_small_tweaks_and_bypasses_large_jumps_or_sky_edits() {
        let sky = SkySettings::default();
        let base = sample_input(&sky);
        let mut state = BakeState::default();
        let p0 = state.plan(&base);
        state.commit(p0);

        // 刚提交后的极小太阳微调（1°）受 33 ms 节流抑制
        let rad1 = 1.0_f32.to_radians();
        let small = IblBakeInput {
            dir_to_light: [ops::sin(rad1), ops::cos(rad1), 0.0, 0.0],
            ..base
        };
        let p_small_throttled = state.plan(&small);
        assert!(!p_small_throttled.capture);

        // 大幅太阳跳变（30°）立即旁路节流并标记 sun_only_change = true
        let rad30 = 30.0_f32.to_radians();
        let big = IblBakeInput {
            dir_to_light: [ops::sin(rad30), ops::cos(rad30), 0.0, 0.0],
            ..base
        };
        let p_big = state.plan(&big);
        assert!(p_big.capture && p_big.sun_only_change && p_big.sun_change_delta >= 0.99);
        state.commit(p_big);

        // 非太阳天空参数改动立即旁路节流且 sun_only_change = false
        let mut changed_sky = SkySettings::default();
        changed_sky.intensity += 1.0;
        let sky_edit = IblBakeInput {
            sky: &changed_sky,
            ..big
        };
        let p_sky = state.plan(&sky_edit);
        assert!(p_sky.capture && !p_sky.sun_only_change);
    }
}
