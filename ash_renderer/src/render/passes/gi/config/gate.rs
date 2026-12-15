//! GI 静态收敛门控状态机与参数位指纹（[`GiEnvKey`] / [`GiSettingsKey`] / [`step_gi_gate`]）。

use super::settings::GiSettings;

/// 淘汰年龄门限（帧）：心跳超过它就回收（60 fps 下 4 秒）。
pub const EVICT_AGE: u32 = 240;
/// 时域更新目标次数：`update_count` 累加到它就封顶（15～30 帧收敛窗口）。
pub const UPDATE_MAX: u32 = 24;
/// 进入冻结前需要连续满足全静止信号的帧数。
pub const STATIC_FRAMES_TO_FREEZE: u32 = 24;
/// 进入冻结前要求的真实活跃 patch 收敛比例下限。
pub const FREEZE_CONVERGED_THRESHOLD: f32 = 0.95;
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

/// 环境指纹：方向光与环境项按位比较，任一 bit 变化即视为环境脏。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GiEnvKey {
    dir: [u32; 3],
    color: [u32; 4],
    ambient: [u32; 4],
}

impl GiEnvKey {
    #[must_use]
    pub fn new(dir_to_light: [f32; 4], light_color: [f32; 4], ambient_color: [f32; 4]) -> Self {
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
        }
    }
}

/// 影响 SCGI 输出的 [`GiSettings`] 按位指纹；新增影响渲染的设置项须同步登记。
///
/// 槽位序：0 `estimation` / 1 `seed` / 2 `normal_source` / 3 `samples` / 4 `warmup` /
/// 5 `short_hysteresis` / 6 `multi_bounce` / 7 `bounce_alloc` / 8 `budget` /
/// 9 `emissive_intensity` / 10 `light_samples` / 11 `spatial_filter` /
/// 12 `spatial_radius` / 13 `temporal_filter` / 14 `temporal_smoothing` /
/// 15 `lookup_samples` / 16 `denoise_passes` / 17 `upsample_bilinear` / 18 `scgi` /
/// 19 `patch_seeding` / 20 `defrag_waves` / 21 `force_update`。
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
}

/// 门控档位：废弃脆性 `ScreenOnly` 冻估计模式，动态过程恒走 `Full`（优先级主动相位轮转），
/// 全静态且真实收敛达标后安全切入 `Frozen`。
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
    let world_converged = signals.active_patches == 0
        || signals.converged_ratio >= FREEZE_CONVERGED_THRESHOLD;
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

#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;
