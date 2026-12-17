//! 环境光照烘焙计划、穷尽字段脏哈希与捕获节流账本。

use std::time::Instant;

use crate::render::passes::sky::SkySettings;

/// 两次捕获的最小间隔（秒）：TOD 连续变化时 IBL 允许滞后这个窗口。
pub(crate) const MIN_CAPTURE_INTERVAL_SECS: f32 = 0.1;
/// 捕获 hash 里相机海拔的量化步长（米）：地面漫游永不触发重烘，飞行按需。
const ALTITUDE_HASH_STEP: f32 = 100.0;

/// 烘焙计划（`draw_frame` 判定，`record_frame` 在 ② 段消费）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IblBakePlan {
    /// 首次使用：cubemap/DFG LUT 布局初始化 + SH/stats/probe 缓冲清零（一辈子一次）。
    pub init: bool,
    /// 重烘：捕获 mip0 → SH 投影/归约/自检 → GlobalProbe → 预滤波 mip1..8。
    pub capture: bool,
    /// 生成 DFG LUT（只做一次；与首次 capture 同帧）。
    pub dfg: bool,
    /// 本次计划烘焙的天空参数 hash（仅 `capture == true` 时有效）。
    pub hash: Option<u64>,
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
    /// 最近一次捕获的墙钟时刻（0.1 s 节流）。
    pub(crate) last_capture: Option<Instant>,
    /// DFG LUT 是否已生成（只生成一次）。
    pub(crate) dfg_baked: bool,
    /// 捕获计数与最近 hash（`ibl_stats` 回显）。
    pub(crate) capture_count: u64,
    pub(crate) last_hash: u64,
}

impl BakeState {
    /// 根据当前状态与输入算本帧烘焙计划（纯判定，不提前落账）。
    pub(crate) fn plan(&self, input: &IblBakeInput<'_>) -> IblBakePlan {
        let init = !self.initialized;
        let mut plan = IblBakePlan {
            init,
            capture: false,
            dfg: false,
            hash: None,
        };
        if !input.enabled {
            return plan;
        }
        let hash = sky_hash(input);
        let stale = self.captured_hash != Some(hash);
        let dfg_missing = !self.dfg_baked;
        let throttled = self
            .last_capture
            .is_some_and(|t| t.elapsed().as_secs_f32() < MIN_CAPTURE_INTERVAL_SECS);
        if (stale || dfg_missing) && !throttled {
            plan.capture = true;
            plan.dfg = dfg_missing;
            plan.hash = Some(hash);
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
            self.last_capture = Some(Instant::now());
            self.capture_count += 1;
        }
    }

    /// IBL 着色器热重载后清除缓存哈希与节流计时，强制下一帧立即重烘。
    pub(crate) fn invalidate_for_reload(&mut self, rebuild_dfg: bool) {
        self.captured_hash = None;
        self.last_capture = None;
        if rebuild_dfg {
            self.dfg_baked = false;
        }
    }
}

/// `sky_hash`：把影响捕获结果的输入 f32 位模式首尾相接地滚一遍 FNV-1a。
///
/// 采用**穷尽字段解构**（禁止 `..`）：未来向 [`SkySettings`] 新增任何字段时，
/// 编译器会强制在本函数里明确决定是否纳入哈希，杜绝静音漏算。
pub(crate) fn sky_hash(input: &IblBakeInput<'_>) -> u64 {
    let SkySettings {
        enabled: _, // 可见天空开关由 `input.enabled` 控制，不改变环境烘焙参数内容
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
        sun_gain,
        sun_radius,
        uniform_enabled,
        uniform_radiance,
    } = *input.sky;

    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |v: f32| {
        for b in v.to_bits().to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    eat(intensity);
    eat(planet_radius);
    eat(atmosphere_height);
    for c in rayleigh_scattering {
        eat(c);
    }
    eat(rayleigh_scale_height);
    eat(mie_scattering);
    eat(mie_scale_height);
    eat(mie_anisotropy);
    for c in ozone_absorption {
        eat(c);
    }
    eat(ozone_center);
    eat(ozone_width);
    for c in ground_albedo {
        eat(c);
    }
    eat(sun_gain);
    eat(sun_radius);
    eat(if uniform_enabled { 1.0 } else { 0.0 });
    for c in uniform_radiance {
        eat(c);
    }
    for c in input.dir_to_light {
        eat(c);
    }
    for c in input.light_color {
        eat(c);
    }
    // 海拔：按 100 m 量化后只吃整数部分（地面漫游的米级差永不触发重烘）
    eat((input.altitude / ALTITUDE_HASH_STEP).floor());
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

        // enabled 不影响烘焙内容哈希
        let mut s = SkySettings::default();
        s.enabled = !s.enabled;
        assert_eq!(sky_hash(&sample_input(&s)), base);

        // 同一 100 m 海拔档内不变，跨 100 m 档即变
        let mut same_bucket = sample_input(&base_sky);
        same_bucket.altitude = 99.5;
        assert_eq!(sky_hash(&same_bucket), base);
        let mut next_bucket = sample_input(&base_sky);
        next_bucket.altitude = 100.5;
        assert_ne!(sky_hash(&next_bucket), base);

        // 逐一扰动每个物理/常量天空字段，均须改变哈希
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
            |s| s.sun_gain += 0.2,
            |s| s.sun_radius += 0.005,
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
    }
}
