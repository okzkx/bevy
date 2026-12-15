//! 环境光照烘焙计划、脏哈希与捕获节流账本。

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
}

/// `sky_hash`：把影响捕获结果的输入 f32 位模式首尾相接地滚一遍 FNV-1a。
/// 含：全部 `SkySettings` 数值字段、常量天空开关与颜色、方向光方向/颜色、
/// 按 100 m 量化的相机海拔。不含 `sky_enabled`（可见天空的开关不改变环境项）。
pub(crate) fn sky_hash(input: &IblBakeInput<'_>) -> u64 {
    let sky = input.sky;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |v: f32| {
        for b in v.to_bits().to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    eat(sky.intensity);
    eat(sky.planet_radius);
    eat(sky.atmosphere_height);
    for c in sky.rayleigh_scattering {
        eat(c);
    }
    eat(sky.rayleigh_scale_height);
    eat(sky.mie_scattering);
    eat(sky.mie_scale_height);
    eat(sky.mie_anisotropy);
    for c in sky.ozone_absorption {
        eat(c);
    }
    eat(sky.ozone_center);
    eat(sky.ozone_width);
    for c in sky.ground_albedo {
        eat(c);
    }
    eat(sky.sun_gain);
    eat(sky.sun_radius);
    eat(if sky.uniform_enabled { 1.0 } else { 0.0 });
    for c in sky.uniform_radiance {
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
