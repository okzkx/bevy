//! GI 静态收敛门控状态机与参数位指纹（[`GiEnvKey`] / [`GiSettingsKey`] / [`step_gi_gate`]）。

use bevy::math::ops;

use super::settings::GiSettings;

/// 淘汰年龄门限（帧）：心跳超过它就回收（60 fps 下 4 秒）。
pub const EVICT_AGE: u32 = 240;
/// 时域更新目标次数：`update_count` 累加到它就封顶（拉长静止收敛窗口，抹平初期黑/亮格）。
pub const UPDATE_MAX: u32 = 48;
/// 进入冻结前需要连续满足全静止信号的帧数。
pub const STATIC_FRAMES_TO_FREEZE: u32 = 48;
/// 进入冻结前要求的真实活跃 patch 收敛比例下限。
pub const FREEZE_CONVERGED_THRESHOLD: f32 = 0.95;
/// 静止超限兜底冻结要求的最低活跃收敛比：防止未估算或空转异常态误冻，同时允许含跨明暗边界体素的静态场景在兜底帧数后冻结。
pub const FORCE_FREEZE_MIN_CONVERGED_RATIO: f32 = 0.50;
/// 进入冻结前要求的平均相对方差上限（超过时继续积累样本，避免带着明显噪点提前锁死）。
pub const FREEZE_MAX_VARIANCE: f32 = 1.25;
/// 相对方差或跨边界体素漂移滞留时的静止兜底冻结上限（帧）：约 2.5 秒（60 fps）后放行，避免静态场景永不冻结。
pub const MAX_STATIC_FRAMES_FORCE_FREEZE: u32 = 150;
/// 冻结后强制全量刷新的默认间隔（帧）：0 = 收敛后完全不跑。
pub const FROZEN_REFRESH_DEFAULT: u32 = 0;

/// 静态收敛门控的运行期配置（环境变量控制，只作验证与回退开关）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GiGateConfig {
    /// 门控总开关（默认开）。
    pub enabled: bool,
    /// 冻结后的强制刷新间隔（帧），0 = 永不强制。
    pub refresh_interval: u32,
}

impl Default for GiGateConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            refresh_interval: FROZEN_REFRESH_DEFAULT,
        }
    }
}

/// 由两个环境变量原始值解析门控配置（纯函数，便于单测）。
#[must_use]
pub fn parse_gate_config(freeze: Option<&str>, refresh: Option<&str>) -> GiGateConfig {
    let default = GiGateConfig::default();
    GiGateConfig {
        enabled: freeze
            .map(str::trim)
            .and_then(|raw| match raw {
                "0" | "false" | "off" => Some(false),
                "1" | "true" | "on" => Some(true),
                _ => None,
            })
            .unwrap_or(default.enabled),
        refresh_interval: refresh
            .map(str::trim)
            .and_then(|raw| raw.parse().ok())
            .unwrap_or(default.refresh_interval),
    }
}

/// 读环境变量 `ASH_GI_FREEZE`（0/1，默认 1）与 `ASH_GI_REFRESH`（帧数，默认 0）。
#[must_use]
pub fn gi_gate_config() -> GiGateConfig {
    parse_gate_config(
        std::env::var("ASH_GI_FREEZE").ok().as_deref(),
        std::env::var("ASH_GI_REFRESH").ok().as_deref(),
    )
}

/// 读 `ASH_GI_EMISSIVE_INCREMENTAL`（默认 1）。
#[must_use]
pub fn emissive_incremental_enabled() -> bool {
    std::env::var("ASH_GI_EMISSIVE_INCREMENTAL")
        .ok()
        .is_none_or(|raw| !matches!(raw.trim(), "0" | "false" | "off"))
}

/// 读 `ASH_GI_PATCH_INCREMENTAL`（默认 1）。
#[must_use]
pub fn patch_incremental_enabled() -> bool {
    std::env::var("ASH_GI_PATCH_INCREMENTAL")
        .ok()
        .is_none_or(|raw| !matches!(raw.trim(), "0" | "false" | "off"))
}

/// 环境指纹：方向光、环境光、IBL 摘要与均匀天空按位比较，任一 bit 变化即视为环境脏。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GiEnvKey {
    dir: [u32; 3],
    color: [u32; 4],
    ambient: [u32; 4],
    ibl_enabled: u32,
    ibl_mode: u32,
    ibl_intensity: u32,
    sky_uniform: [u32; 4],
}

impl GiEnvKey {
    #[must_use]
    pub fn new(
        dir_to_light: [f32; 4],
        light_color: [f32; 4],
        ambient_color: [f32; 4],
        ibl_summary: (u32, u32, f32),
        sky_uniform: [f32; 4],
    ) -> Self {
        let low = |v: [f32; 4]| [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()];
        let full = |v: [f32; 4]| {
            [
                v[0].to_bits(),
                v[1].to_bits(),
                v[2].to_bits(),
                v[3].to_bits(),
            ]
        };
        Self {
            dir: low(dir_to_light),
            color: full(light_color),
            ambient: full(ambient_color),
            ibl_enabled: ibl_summary.0,
            ibl_mode: ibl_summary.1,
            ibl_intensity: ibl_summary.2.to_bits(),
            sky_uniform: full(sky_uniform),
        }
    }
}

/// 影响 SCGI 输出的 [`GiSettings`] 按位指纹；新增影响渲染的设置项须同步登记。
///
/// 槽位序（24 槽）：0 `estimation` / 1 `seed` / 2 `normal_source` / 3 `samples` / 4 `warmup` /
/// 5 `short_hysteresis` / 6 `multi_bounce` / 7 `bounce_alloc` / 8 `budget` /
/// 9 `emissive_intensity` / 10 `light_samples` / 11 `spatial_filter` /
/// 12 `spatial_radius` / 13 `temporal_filter` / 14 `temporal_smoothing` /
/// 15 `lookup_samples` / 16 `denoise_passes` / 17 `upsample_bilinear` / 18 `scgi` /
/// 19 `patch_seeding` / 20 `defrag_waves` / 21 `force_update` /
/// 22 `mask_alpha_test` / 23 `rotation_stride`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GiSettingsKey {
    bits: [u32; SETTINGS_KEY_SLOTS],
}

/// [`GiSettingsKey`] 登记的字段数。
pub const SETTINGS_KEY_SLOTS: usize = 24;

impl GiSettingsKey {
    #[must_use]
    pub fn new(settings: &GiSettings) -> Self {
        let mut bits = [0u32; SETTINGS_KEY_SLOTS];
        let mut next = 0usize;
        let mut put = |value: u32| {
            bits[next] = value;
            next += 1;
        };
        put(u32::from(settings.estimation));
        put(u32::from(settings.seed));
        put(settings.normal_source);
        put(settings.samples);
        put(settings.warmup);
        put(settings.short_hysteresis.to_bits());
        put(u32::from(settings.multi_bounce));
        put(u32::from(settings.bounce_alloc));
        put(settings.budget);
        put(settings.emissive_intensity.to_bits());
        put(settings.light_samples);
        put(u32::from(settings.spatial_filter));
        put(settings.spatial_radius.to_bits());
        put(u32::from(settings.temporal_filter));
        put(settings.temporal_smoothing.to_bits());
        put(settings.lookup_samples);
        put(settings.denoise_passes);
        put(u32::from(settings.upsample_bilinear));
        put(u32::from(settings.scgi));
        put(u32::from(settings.patch_seeding));
        put(settings.defrag_waves);
        put(u32::from(settings.force_update));
        put(u32::from(settings.mask_alpha_test));
        put(settings.rotation_stride);
        debug_assert_eq!(next, SETTINGS_KEY_SLOTS, "设置指纹字段数与登记不符");
        Self { bits }
    }
}

/// 门控 CPU + 异步收敛信号汇总输入。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiStaticSignals {
    pub scene_clean: bool,
    pub light_writes_total: u64,
    pub env_key: GiEnvKey,
    pub env_bake: bool,
    pub settings_key: GiSettingsKey,
    /// 强制每帧更新：开 = 按"永远脏"处理，固定走 [`GiGateTier::Full`]。
    pub force_update: bool,
    /// 上一完成帧的活跃 patch 数（0 表示空场或刚启用）。
    pub active_patches: u32,
    /// 上一完成帧的真实活跃收敛比例（`converged / active`，`[0.0, 1.0]`）。
    pub converged_ratio: f32,
    /// 上一完成帧已估计 patch 的平均相对方差（CV²）；非有限值按未就绪放行。
    pub variance_mean: f32,
}

/// 门控档位：动态过程恒走 `Full`（优先级主动相位轮转），全静态且真实收敛达标后安全切入 `Frozen`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GiGateTier {
    /// 主动轮转全链：新槽与剧变槽当帧必估，稳态槽按 `1/N` 平稳轮转。
    #[default]
    Full,
    /// 全静态真收敛安全冻结：整链跳过，合成端读最后有效帧槽的持久辐照度图。
    Frozen,
}

/// 门控跨帧状态。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiGateState {
    pub static_frames: u32,
    pub world_settled: bool,
    pub frozen: bool,
    pub frames_since_full: u32,
    pub skipped_total: u64,
    pub last_full_frame: u32,
    pub prev_light_writes: Option<u64>,
    pub prev_env: Option<GiEnvKey>,
    pub prev_settings: Option<GiSettingsKey>,
}

/// 门控只读快照（发布到常驻表供 BRP `gi_stats.gate` 读取）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GiGateSnapshot {
    pub frozen: bool,
    pub tier: GiGateTier,
    pub converged: bool,
    pub world_settled: bool,
    pub camera_static: bool,
    pub env_static: bool,
    pub light_static: bool,
    pub scene_clean: bool,
    pub settings_static: bool,
    pub history_ready: bool,
    pub debug_view: bool,
    pub env_bake: bool,
    pub static_frames: u32,
    pub frames_since_full: u32,
    pub last_full_frame: u32,
    pub skipped_total: u64,
    pub refresh_interval: u32,
}

/// 推进一步门控状态机，返回本帧快照。
#[must_use]
pub fn step_gi_gate(
    state: &mut GiGateState,
    config: GiGateConfig,
    signals: GiStaticSignals,
    camera_static: bool,
    history_ready: bool,
    debug_view: bool,
    frame_index: u32,
) -> GiGateSnapshot {
    let refresh_interval = config.refresh_interval;
    let env_static = state.prev_env == Some(signals.env_key) && !signals.env_bake;
    let light_static = state.prev_light_writes == Some(signals.light_writes_total);
    let scene_clean = signals.scene_clean;
    let settings_static = state.prev_settings == Some(signals.settings_key);
    let camera_static = camera_static && !signals.force_update;
    let world_static =
        env_static && light_static && scene_clean && settings_static && !signals.force_update;
    if camera_static && world_static {
        state.static_frames = state.static_frames.saturating_add(1);
    } else {
        state.static_frames = 0;
    }
    let variance_settled = !signals.variance_mean.is_finite()
        || signals.variance_mean <= FREEZE_MAX_VARIANCE
        || state.static_frames >= MAX_STATIC_FRAMES_FORCE_FREEZE;
    let ratio_settled = signals.converged_ratio >= FREEZE_CONVERGED_THRESHOLD
        || (state.static_frames >= MAX_STATIC_FRAMES_FORCE_FREEZE
            && signals.converged_ratio >= FORCE_FREEZE_MIN_CONVERGED_RATIO);
    let world_converged = signals.active_patches == 0 || (ratio_settled && variance_settled);
    let converged = state.static_frames >= STATIC_FRAMES_TO_FREEZE && world_converged;
    if world_static {
        if converged {
            state.world_settled = true;
        }
    } else {
        state.world_settled = false;
    }
    let refresh_due = refresh_interval != 0 && state.frames_since_full >= refresh_interval;
    let can_freeze =
        config.enabled && converged && history_ready && !debug_view && !refresh_due;
    let tier = if can_freeze {
        GiGateTier::Frozen
    } else {
        GiGateTier::Full
    };
    let frozen = tier == GiGateTier::Frozen;
    state.frozen = frozen;
    state.prev_env = Some(signals.env_key);
    state.prev_light_writes = Some(signals.light_writes_total);
    state.prev_settings = Some(signals.settings_key);
    if tier == GiGateTier::Full {
        state.frames_since_full = 0;
        state.last_full_frame = frame_index;
    } else {
        state.frames_since_full = state.frames_since_full.saturating_add(1);
        state.skipped_total = state.skipped_total.saturating_add(1);
    }
    GiGateSnapshot {
        frozen,
        tier,
        converged,
        world_settled: state.world_settled,
        camera_static,
        env_static,
        light_static,
        scene_clean,
        settings_static,
        history_ready,
        debug_view,
        env_bake: signals.env_bake,
        static_frames: state.static_frames,
        frames_since_full: state.frames_since_full,
        last_full_frame: state.last_full_frame,
        skipped_total: state.skipped_total,
        refresh_interval,
    }
}

/// 强瞬态加速窗口总帧数（仅开关太阳、大幅角度跳变、局部光源/非流式几何变动触发）。
pub const STRONG_BOOST_FRAMES: u32 = 16;
/// 屏幕时域稳像基准新帧权重（稳态与纯贴图流送锁定此值，避免 1/4 屏长期递归糊化）。
pub const BASE_SCREEN_TEMPORAL_ALPHA: f32 = 0.25;
/// 剧烈跳变时的屏幕时域稳像新帧权重上限。
pub const MAX_SCREEN_TEMPORAL_ALPHA: f32 = 0.50;
/// 连续响应系数每帧指数衰减因子。
const RESPONSE_DECAY_FACTOR: f32 = 0.86;
/// 连续响应系数归零截断阈值。
const RESPONSE_ZERO_EPS: f32 = 0.005;
/// 密闭室内室外权重保护门限（低于此值视为全密闭室内，室外太阳变动零响应）。
const ENCLOSED_INDOOR_THRESHOLD: f32 = 0.005;

/// Rec.709 物理亮度（用于光照强度相对变化度量）。
#[must_use]
pub fn luma_rec709(c: [f32; 4]) -> f32 {
    (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]).max(0.0)
}

/// 评估两帧之间太阳方向、光强与环境光的连续变化幅度。
///
/// 返回 `(sun_delta ∈ [0, 1], sun_jump, ambient_delta ∈ [0, 1])`：
/// - 太阳开关切换、夹角 ≥ 15° 或光强相对变化 ≥ 40% 判为 `sun_jump = true`；
/// - 极小角度抖动（`< 0.01°`）归零，避免浮点微抖引起无效响应。
#[must_use]
pub fn evaluate_env_change(
    prev_dir: [f32; 3],
    prev_light_luma: f32,
    prev_ambient_luma: f32,
    cur_dir: [f32; 4],
    cur_light_color: [f32; 4],
    cur_ambient_color: [f32; 4],
) -> (f32, bool, f32) {
    let cur_luma = luma_rec709(cur_light_color);
    let cur_amb = luma_rec709(cur_ambient_color);

    let prev_on = prev_light_luma > 1e-3;
    let cur_on = cur_luma > 1e-3;
    let mut sun_jump = prev_on != cur_on;

    let mut angle_resp = 0.0f32;
    if prev_on && cur_on {
        let len_a = (prev_dir[0] * prev_dir[0] + prev_dir[1] * prev_dir[1] + prev_dir[2] * prev_dir[2]).sqrt();
        let len_b = (cur_dir[0] * cur_dir[0] + cur_dir[1] * cur_dir[1] + cur_dir[2] * cur_dir[2]).sqrt();
        if len_a > 1e-6 && len_b > 1e-6 {
            let dot = ((prev_dir[0] * cur_dir[0] + prev_dir[1] * cur_dir[1] + prev_dir[2] * cur_dir[2])
                / (len_a * len_b))
                .clamp(-1.0, 1.0);
            let angle_deg = ops::acos(dot).to_degrees();
            if angle_deg >= 0.01 {
                if angle_deg >= 15.0 - 1e-3 {
                    sun_jump = true;
                }
                angle_resp = ops::powf((angle_deg / 15.0).clamp(0.0, 1.0), 0.85);
            }
        }
    }

    let rel_light = (cur_luma - prev_light_luma).abs() / prev_light_luma.max(cur_luma).max(1e-3);
    if rel_light >= 0.40 {
        sun_jump = true;
    }
    let int_resp = (rel_light / 0.40).clamp(0.0, 1.0);
    let sun_delta = if prev_on != cur_on {
        1.0
    } else {
        angle_resp.max(int_resp)
    };

    let rel_amb = (cur_amb - prev_ambient_luma).abs() / prev_ambient_luma.max(cur_amb).max(1e-3);
    let ambient_delta = (rel_amb / 0.40).clamp(0.0, 1.0);
    (sun_delta, sun_jump, ambient_delta)
}

/// 全局光照连续响应状态机输入。
#[derive(Clone, Copy, Debug)]
pub struct GiResponseInput {
    pub dir_to_light: [f32; 4],
    pub light_color: [f32; 4],
    pub ambient_color: [f32; 4],
    pub outdoor_factor: f32,
    pub geometry_clean: bool,
    pub streaming_active: bool,
    pub model_only_small_move: bool,
    pub light_static: bool,
    pub env_bake: bool,
    pub env_bake_sun_only: bool,
    pub env_bake_delta: f32,
    pub settings_static: bool,
}

/// 全局光照连续响应状态机输出（写入 UBO 与屏幕时域稳像推送常量）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GiResponseOutput {
    /// 强瞬态加速余量（`0..=16`），仅真实剧变时非零。
    pub strong_boost_frames: u32,
    /// 室外太阳变化平滑响应强度（`[0.0, 1.0]`），着色器按单格受光占比调制。
    pub sun_response: f32,
    /// 全局场景/局部光源变化响应强度（`[0.0, 1.0]`），对室内外所有格子生效。
    pub scene_response: f32,
    /// 1/4 屏幕时域稳像新帧权重（`[0.25, 0.50]`）。
    pub screen_temporal_alpha: f32,
}

/// 全局光照跨帧平滑响应状态机：按太阳、场景与流式变动幅度连续调制估计响应与屏幕时域权重。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiResponseState {
    prev_dir: Option<[f32; 3]>,
    prev_light_luma: Option<f32>,
    prev_ambient_luma: Option<f32>,
    strong_boost_frames: u32,
    sun_response: f32,
    scene_response: f32,
}

impl GiResponseState {
    /// 表面缓存重建或开关重置时调用：激活一轮完整收敛并清除历史环境基线。
    pub fn on_reset(&mut self) {
        self.prev_dir = None;
        self.prev_light_luma = None;
        self.prev_ambient_luma = None;
        self.strong_boost_frames = STRONG_BOOST_FRAMES;
        self.sun_response = 0.0;
        self.scene_response = 1.0;
    }

    /// 推进一步连续响应状态机，输出本帧着色器参数。
    #[must_use]
    pub fn step(&mut self, input: GiResponseInput) -> GiResponseOutput {
        let cur_dir = [
            input.dir_to_light[0],
            input.dir_to_light[1],
            input.dir_to_light[2],
        ];
        let cur_light_luma = luma_rec709(input.light_color);
        let cur_amb_luma = luma_rec709(input.ambient_color);

        // 先对上帧余量做自然衰减。
        self.strong_boost_frames = self.strong_boost_frames.saturating_sub(1);
        self.sun_response *= RESPONSE_DECAY_FACTOR;
        if self.sun_response < RESPONSE_ZERO_EPS {
            self.sun_response = 0.0;
        }
        self.scene_response *= RESPONSE_DECAY_FACTOR;
        if self.scene_response < RESPONSE_ZERO_EPS {
            self.scene_response = 0.0;
        }

        let (Some(prev_dir), Some(prev_light_luma), Some(prev_amb_luma)) =
            (self.prev_dir, self.prev_light_luma, self.prev_ambient_luma)
        else {
            self.prev_dir = Some(cur_dir);
            self.prev_light_luma = Some(cur_light_luma);
            self.prev_ambient_luma = Some(cur_amb_luma);
            return self.current_output();
        };

        let (sun_delta, sun_jump, ambient_delta) = evaluate_env_change(
            prev_dir,
            prev_light_luma,
            prev_amb_luma,
            input.dir_to_light,
            input.light_color,
            input.ambient_color,
        );
        self.prev_dir = Some(cur_dir);
        self.prev_light_luma = Some(cur_light_luma);
        self.prev_ambient_luma = Some(cur_amb_luma);

        let outdoor = if input.outdoor_factor.is_finite() {
            input.outdoor_factor.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let outdoor_sun_gate = if outdoor <= ENCLOSED_INDOOR_THRESHOLD {
            0.0
        } else {
            outdoor
        };

        let mut eff_sun_delta = sun_delta * outdoor_sun_gate;
        let mut eff_sun_jump = sun_jump && outdoor > ENCLOSED_INDOOR_THRESHOLD;

        let mut strong_env_bake = false;
        if input.env_bake {
            if input.env_bake_sun_only {
                let bake_delta = if input.env_bake_delta.is_finite() {
                    input.env_bake_delta.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                eff_sun_delta = eff_sun_delta.max((bake_delta * outdoor_sun_gate).clamp(0.0, 0.85));
                if bake_delta >= 0.99 && outdoor > ENCLOSED_INDOOR_THRESHOLD {
                    eff_sun_jump = true;
                }
            } else if outdoor > ENCLOSED_INDOOR_THRESHOLD {
                strong_env_bake = true;
            }
        }

        let strong_geometry =
            !input.geometry_clean && !input.streaming_active && !input.model_only_small_move;
        let strong_global = !input.light_static
            || strong_geometry
            || !input.settings_static
            || ambient_delta >= 0.40
            || strong_env_bake;

        if strong_global {
            self.strong_boost_frames = STRONG_BOOST_FRAMES;
            self.scene_response = 1.0;
        }
        if eff_sun_jump {
            self.strong_boost_frames = STRONG_BOOST_FRAMES;
            self.sun_response = 1.0;
            self.scene_response = self.scene_response.max(0.65 * outdoor_sun_gate);
        } else if eff_sun_delta > 0.0 {
            self.sun_response = self.sun_response.max(eff_sun_delta.clamp(0.0, 0.85));
        }
        if !input.geometry_clean && input.streaming_active {
            self.scene_response = self.scene_response.max(0.15);
        } else if !input.geometry_clean && input.model_only_small_move {
            self.scene_response = self.scene_response.max(0.25);
        }
        if ambient_delta > 0.0 && ambient_delta < 0.40 {
            self.scene_response = self.scene_response.max(ambient_delta.clamp(0.0, 0.60));
        }

        self.current_output()
    }

    fn current_output(&self) -> GiResponseOutput {
        let strong_t = (self.strong_boost_frames as f32 / STRONG_BOOST_FRAMES as f32).clamp(0.0, 1.0);
        let drive = strong_t
            .max(self.scene_response * 0.50)
            .max(self.sun_response * 0.35);
        let screen_temporal_alpha = (BASE_SCREEN_TEMPORAL_ALPHA
            + (MAX_SCREEN_TEMPORAL_ALPHA - BASE_SCREEN_TEMPORAL_ALPHA) * drive)
            .clamp(BASE_SCREEN_TEMPORAL_ALPHA, MAX_SCREEN_TEMPORAL_ALPHA);
        GiResponseOutput {
            strong_boost_frames: self.strong_boost_frames,
            sun_response: self.sun_response,
            scene_response: self.scene_response,
            screen_temporal_alpha,
        }
    }
}

#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;
