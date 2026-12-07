//! 表面缓存全局光照：Volume/cell 格子系统、patch 池与分配回收、光线求交估计与
//! 空间/时域滤波、1/4 屏幕查表与全分辨率上采样、patch 调试视图。
//!
//! `GiSettings::enabled = false` = 不录任何 dispatch、不建视图，画面与关 GI 时逐位一致。
//!
//! 帧内顺序（④.5 段，G-buffer 转只读之后、合成之前）：`scrolling → eviction → defrag × waves
//! → patch_alloc → emissive_build → light_sampling → estimation → bounce_alloc →
//! spatial_filter → temporal_filter → screen_gather → denoise × 遍 → upsample`，再加一道
//! compute→片元屏障给 ⑧ 段视图与合成查表读。先腾空间再分配，同帧被释放的槽本帧播种即可复用。
//!
//! 子模块：[`volume`] 格子系统 CPU 镜像；[`patch_allocation`] 播种 dispatch 与录制束；
//! [`estimation`] 光线求交估计；[`filtering`] 空间/时域滤波；[`screen_gather`] 1/4 查表、
//! 去噪与上采样；[`patch_view`] 调试视图（覆盖图/方片/体素线框）。
//! 常驻表与 GI UBO 在 `resident/tables/surface_cache_table.rs`。

pub mod estimation;
pub mod filtering;
pub mod patch_allocation;
pub mod patch_view;
pub mod screen_gather;
pub mod volume;

use ash::{vk, Device};

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{DescSet, SetLayouts};
use crate::render::core::binding::shader_abi;
use crate::render::core::pipeline::compute::ComputePipeline;
use crate::render::core::pipeline::fullscreen::FullscreenPipeline;
use crate::render::core::pipeline::graphics::create_graphics_pipeline;
use crate::render::core::record::compute::{ComputeHandles, Handoff};
use crate::render::passes::gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC;
use crate::render::passes::ibl::IBL_SET_DESC;
use crate::render::passes::post::smaa::LDR_FORMAT;
use crate::render::passes::ray_tracing::RAY_TRACING_SET_DESC;
use crate::render::passes::shadow::shadow_map::SHADOW_SET_DESC;
use crate::render::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use crate::render::resident::tables::frame_uniform_table::FRAME_UNIFORM_SET_DESC;
use crate::render::resident::tables::instance_table::INSTANCE_SET_DESC;
use crate::render::resident::tables::surface_cache_table::GI_SET_DESC;
use crate::render::Context;

pub use self::estimation::{
    GiBounceAllocDraw, GiEmissiveBuildDraw, GiEstimationDraw, GiLightSampleDraw,
};
pub use self::filtering::{GiSpatialFilterDraw, GiTemporalFilterDraw};
pub use self::patch_allocation::GiAllocDraw;
pub use self::patch_view::GiViewDraw;
pub use self::screen_gather::{GiDenoiseDraw, GiScreenGatherDraw, GiUpsampleDraw};
pub use self::volume::SurfaceCacheConfig;

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 淘汰年龄门限（帧）：心跳超过它就回收（60 fps 下 4 秒，Unity 同值 240）。
pub const EVICT_AGE: u32 = 240;
/// 时域更新目标次数：`update_count` 累加到它就封顶（estimation 更新与视图收敛色阶都读它）。
pub const UPDATE_MAX: u32 = 32;

// ——————————————————————————————————————————————————————————————
// 静态收敛门控（11.8）：相机静止 + 环境不变 + 场景无脏集连续足够多帧后，
// 整条 GI 链改为跳过，直到任一信号失效。只加调度层，不改任何 pass 的算法。
// ——————————————————————————————————————————————————————————————

/// 进入冻结前需要连续满足"相机静止 + 环境不变 + 场景无脏集"的帧数。
///
/// 对齐 [`UPDATE_MAX`]：patch 的等效样本累计到它就封顶，此后继续每帧采样只是维持
/// 而不是提高质量；因此"连续 32 帧没东西变"是"再来一帧也不会有新信息"的保守近似。
pub const STATIC_FRAMES_TO_FREEZE: u32 = 32;

/// 冻结后强制全量刷新的默认间隔（帧）：0 = 收敛后完全不跑（默认）。
pub const FROZEN_REFRESH_DEFAULT: u32 = 0;

/// 静态收敛门控的运行期配置（环境变量，只作验证与回退开关，不是画质参数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GiGateConfig {
    /// 门控总开关。关 = 每帧照旧全量跑（11.8.4 的 A/B 对照臂与回退用；默认开）。
    pub enabled: bool,
    /// 冻结后的强制刷新间隔（帧），0 = 收敛后完全不跑（默认）。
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

/// 由两个环境变量原始值解析门控配置（纯函数，便于单测；`None` = 未设置/非法）。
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
///
/// 不新开 [`GiSettings`] 项的理由：这是调度策略而不是画质参数，画质档位不该携带它；
/// 同时 BRP `gi_stats.gate` 会把两个值如实报出来，可观测不留暗门。
#[must_use]
pub fn gi_gate_config() -> GiGateConfig {
    parse_gate_config(
        std::env::var("ASH_GI_FREEZE").ok().as_deref(),
        std::env::var("ASH_GI_REFRESH").ok().as_deref(),
    )
}

/// 环境指纹：方向光与环境项（含相机环境光覆盖）按位比较。
///
/// 任一项变化 = 环境变了，必须解冻重跑——`estimation.wgsl` 与 IBL 种子都读这些量，
/// 冻结在旧值上会画出与灯光不符的间接光。按位（而不是 epsilon）比较是有意的：
/// 宁可偶尔多跑一帧，也不要因为容差把真实的缓慢变化吃掉。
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

/// 门控的四路 CPU 信号（`draw_frame` 汇总，`prepare_gi` 只消费）。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiStaticSignals {
    /// 账本本帧无增删换绑/矩阵变更、无资产管理事件、无待盘点行，且两套奇偶脏标为空。
    pub scene_clean: bool,
    /// 光源常驻表累计写入次数：一帧内变大就说明有灯被改/增/删（含两个帧槽各写一次）。
    pub light_writes_total: u64,
    /// 本帧方向光与环境项指纹。
    pub env_key: GiEnvKey,
    /// 本帧有待烘焙的环境光照（天空/太阳/海拔变化 ⇒ `IblBakePlan` 非空）。
    /// 环境光照正在变，间接光本帧就会变，必须解冻。
    pub env_bake: bool,
}

/// 门控跨帧状态（本体在 `GiFrameLocal`，快照发布到常驻表供 BRP 读）。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiGateState {
    /// 连续满足全部静止信号的帧数（任一失效清零）。
    pub static_frames: u32,
    /// 上一帧是否冻结。
    pub frozen: bool,
    /// 距上一次真正录制全量 GI 链的帧数（全量帧清零，冻结帧递增）。
    pub frames_since_full: u32,
    /// 累计跳过帧数。
    pub skipped_total: u64,
    /// 上一次全量帧的 GI 帧号。
    pub last_full_frame: u32,
    /// 上一帧的光源累计写入次数（比大小用）。
    pub prev_light_writes: Option<u64>,
    /// 上一帧的环境指纹。
    pub prev_env: Option<GiEnvKey>,
}

/// 门控只读快照（BRP `gi_stats.gate`；判定线⑧的读数源）。
///
/// 逐项列出信号而不只报 `frozen`：没冻结时要能一眼看出是哪一路没成立。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GiGateSnapshot {
    pub frozen: bool,
    /// 连续静止帧数是否已到 [`STATIC_FRAMES_TO_FREEZE`]。
    pub converged: bool,
    pub camera_static: bool,
    pub env_static: bool,
    pub light_static: bool,
    pub scene_clean: bool,
    /// 上一全量帧真的写过全分辨率辐照度（冻结期间合成要读它）。
    pub history_ready: bool,
    /// 开着调试视图/体素线框：这些读数逐帧在变，一律不冻结。
    pub debug_view: bool,
    /// 本帧环境光照需要重烘焙（`IblBakePlan` 非空）。
    pub env_bake: bool,
    /// 静态帧计数已到阈值。
    pub static_frames: u32,
    pub frames_since_full: u32,
    pub last_full_frame: u32,
    pub skipped_total: u64,
    pub refresh_interval: u32,
}

/// 推进一步门控状态机，返回本帧快照（`frozen` = 本帧整链跳过）。
///
/// 三个信号都必须成立才累计静止帧；累计到 [`STATIC_FRAMES_TO_FREEZE`] 后，
/// 还要"历史可用"（上一全量帧写过辐照度图）且没开调试视图才允许冻结。
/// 冻结期间 `frames_since_full` 递增，到 `refresh_interval` 就放一帧全量（0 = 永不）。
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
    if camera_static && env_static && light_static && scene_clean {
        state.static_frames = state.static_frames.saturating_add(1);
    } else {
        state.static_frames = 0;
    }
    let converged = state.static_frames >= STATIC_FRAMES_TO_FREEZE;
    let refresh_due = refresh_interval != 0 && state.frames_since_full >= refresh_interval;
    let frozen = config.enabled && converged && history_ready && !debug_view && !refresh_due;
    state.frozen = frozen;
    state.prev_env = Some(signals.env_key);
    state.prev_light_writes = Some(signals.light_writes_total);
    if frozen {
        state.frames_since_full = state.frames_since_full.saturating_add(1);
        state.skipped_total = state.skipped_total.saturating_add(1);
    } else {
        state.frames_since_full = 0;
        // 非冻结帧就是"本帧会全量跑"，把它的 GI 帧号记成最后一次全量帧。
        state.last_full_frame = frame_index;
    }
    GiGateSnapshot {
        frozen,
        converged,
        camera_static,
        env_static,
        light_static,
        scene_clean,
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
/// 一档画质画像的九项参数（Unity `SurfaceCacheGIVolumeOverride` 的
/// `PresetStatic` 同款分组：采样/滤波/去噪/预算一并给）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityPreset {
    pub samples: u32,
    pub warmup: u32,
    pub budget: u32,
    pub short_hysteresis: f32,
    pub lookup_samples: u32,
    pub denoise_passes: u32,
    pub spatial_radius: f32,
    pub defrag_waves: u32,
    /// 是否申请新建 bounce patch。Unity 只有 High/Ultra 打开，Medium 档
    /// 只"读多跳、不新建"——这里照抄该分层。
    pub bounce_alloc: bool,
}

/// 画质档位：选档一次性写好九项；任何一项被单独改过就转 [`GiQuality::Custom`]
/// （`GiQuality::of` 反查，避免"档位写着 High、参数其实是手改值"的谎报）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GiQuality {
    Low,
    #[default]
    Medium,
    High,
    Ultra,
    /// 手改过任一档位字段（单项 `gi_set`、面板滑杆）。
    Custom,
}

impl GiQuality {
    /// 档位画像；`Custom` 没有画像（保留现值）。
    #[must_use]
    pub fn preset(self) -> Option<QualityPreset> {
        let low = QualityPreset {
            samples: 1,
            warmup: 2,
            budget: 131_072,
            short_hysteresis: 0.90,
            lookup_samples: 2,
            denoise_passes: 1,
            spatial_radius: 2.0,
            defrag_waves: 2,
            bounce_alloc: false,
        };
        let medium = QualityPreset {
            samples: 2,
            warmup: 4,
            budget: 262_144,
            short_hysteresis: 0.85,
            lookup_samples: 3,
            denoise_passes: 2,
            spatial_radius: 3.0,
            defrag_waves: 2,
            bounce_alloc: false,
        };
        let high = QualityPreset {
            samples: 4,
            warmup: 4,
            budget: 524_288,
            short_hysteresis: 0.75,
            lookup_samples: 8,
            denoise_passes: 3,
            spatial_radius: 3.0,
            defrag_waves: 4,
            bounce_alloc: true,
        };
        let ultra = QualityPreset {
            samples: 8,
            warmup: 8,
            budget: 1_048_576,
            short_hysteresis: 0.65,
            lookup_samples: 16,
            denoise_passes: 4,
            spatial_radius: 3.0,
            defrag_waves: 8,
            bounce_alloc: true,
        };
        match self {
            Self::Low => Some(low),
            Self::Medium => Some(medium),
            Self::High => Some(high),
            Self::Ultra => Some(ultra),
            Self::Custom => None,
        }
    }

    /// 把档位写进设置（`Custom` 不动设置）。
    pub fn apply(self, settings: &mut GiSettings) {
        let Some(p) = self.preset() else {
            settings.quality = Self::Custom;
            return;
        };
        settings.samples = p.samples;
        settings.warmup = p.warmup;
        settings.budget = p.budget;
        settings.short_hysteresis = p.short_hysteresis;
        settings.lookup_samples = p.lookup_samples;
        settings.denoise_passes = p.denoise_passes;
        settings.spatial_radius = p.spatial_radius;
        settings.defrag_waves = p.defrag_waves;
        settings.bounce_alloc = p.bounce_alloc;
        settings.quality = self;
    }

    /// 反查：九项与哪一档完全一致就是哪一档，否则 `Custom`。
    #[must_use]
    pub fn of(settings: &GiSettings) -> Self {
        let fields = |p: QualityPreset| {
            p.samples == settings.samples
                && p.warmup == settings.warmup
                && p.budget == settings.budget
                && (p.short_hysteresis - settings.short_hysteresis).abs() < 1e-6
                && p.lookup_samples == settings.lookup_samples
                && p.denoise_passes == settings.denoise_passes
                && (p.spatial_radius - settings.spatial_radius).abs() < 1e-6
                && p.defrag_waves == settings.defrag_waves
                && p.bounce_alloc == settings.bounce_alloc
        };
        for q in [Self::Low, Self::Medium, Self::High, Self::Ultra] {
            if q.preset().is_some_and(fields) {
                return q;
            }
        }
        Self::Custom
    }

    /// BRP/面板用的稳定名称（小写）。
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
            Self::Custom => "custom",
        }
    }

    /// 面板显示名（中文，与 Unity 档位名对应）。
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "低（Low）",
            Self::Medium => "中（Medium · 默认）",
            Self::High => "高（High）",
            Self::Ultra => "极高（Ultra）",
            Self::Custom => "自定义（Custom）",
        }
    }

    /// 名称解析（BRP `quality` 参数；大小写不敏感）。
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "ultra" => Some(Self::Ultra),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// 表面缓存设置（宿主真源；BRP `gi_set` 写）。
#[derive(Clone, Copy, bevy::prelude::Resource)]
pub struct GiSettings {
    /// 总开关：默认开（默认画质档位）；关 = 不录 dispatch、不建视图（画面与关 GI 时逐位一致）。
    pub enabled: bool,
    /// 调试视图号：0 = 关；1 覆盖 / 2 级联 / 3 桶 / 4 rank / 5 心跳 / 6 池水位 /
    /// 7 位置偏离 / 8 cell 归属。
    pub view: u32,
    /// 视图形态：0 = 覆盖图（主）；1 = 覆盖图 + 方片；2 = 只方片。
    pub form: u32,
    /// 法线来源：0 = 深度差分平面法线（默认）；1 = G-buffer 着色法线（A/B 对照）。
    pub normal_source: u32,
    /// 播种开关（0 = 只回收不播种，A/B 用）。
    pub seed: bool,
    /// 每帧整理波数（0 = 不整理；每波 512 条）。
    pub defrag_waves: u32,
    /// 估计开关：关 = 不录 estimation dispatch，patch 表只有 IBL 种子
    /// （与关估计时画面逐字节一致；默认开）。
    pub estimation: bool,
    /// 每 patch 每帧样本档（1/2/4/8）。预算不足时宿主降到下界 1 再写 UBO。
    pub samples: u32,
    /// 预热倍率（1/2/4/8）：`update_count == 0` 且 rank 0 的 patch 一次吃这么多倍样本。
    pub warmup: u32,
    /// 方差引导时域混合的短时滞后（0.5～0.99；越小越跟手、越大越稳）。
    pub short_hysteresis: f32,
    /// 多跳开关：命中点查自己所属 cell 的 patch（读上一帧）。
    pub multi_bounce: bool,
    /// 每帧射线预算（射线数 = 活跃 patch × 样本档 × 每样本射线数）。
    pub budget: u32,
    /// 自发光三角形强度倍数（Unity `_EmissiveTriangleIntensityMultiplier` 同款）。
    pub emissive_intensity: f32,
    /// 光源侧采样清单长度（每帧从灯位向锥内采样的条数）。
    pub light_samples: u32,
    /// patch 级空间滤波开关（关 = 直拷 estimation 输出，A 与源逐位一致）。
    pub spatial_filter: bool,
    /// 切平面采样半径（该 patch 所在级联的体素边长倍数）。
    pub spatial_radius: f32,
    /// patch 级时域后滤波开关（关 = 直拷空间滤波输出）。
    pub temporal_filter: bool,
    /// 时域平滑度 [0,1]：上一帧权重 = `lerp(0.9, 0.95, smoothing)`。
    pub temporal_smoothing: f32,
    /// 每 1/4 像素的查表样本数（1..=16；默认 3 = 播种点 + 对角 + 块心，前三样本
    /// 的取值固定，样本数大于 3 时多出来的是块内其余子像素的低差异摊开）。
    pub lookup_samples: u32,
    /// 1/4 目标去噪遍数（0 = 不去噪；每遍 3×3，步长 `{1,2,2,3}`）。
    pub denoise_passes: u32,
    /// 上采样是否退回纯双线性（A/B 对照；默认双边）。
    pub upsample_bilinear: bool,
    /// SCGI 注入开关：合成 pass 是否用 `scgi_irradiance` 替换 Volume 内不透明像素的
    /// IBL 漫反射。与 `enabled`（生产者）正交；关 = 整条屏幕链不录、画面回到不注入 SCGI 的基线。
    pub scgi: bool,
    /// 画质档位（Low/Medium/High/Ultra/Custom）；改档一次性写好九项，
    /// 单项改动会让 `GiQuality::of` 把它归为 `Custom`。
    pub quality: GiQuality,
    /// 新 patch 是否用上一帧 1/4 屏幕辐照度做种子（关 = 只吃 IBL 基线）。
    pub patch_seeding: bool,
    /// 是否真正申请 bounce patch（关 = 命中点只读已有 patch，Unity Medium 档语义）。
    /// 与 `multi_bounce`（读多跳）正交：读多跳可以开、申请可以关。
    pub bounce_alloc: bool,
    /// Volume/池规格（只在关态改；改后重建表）。
    pub config: SurfaceCacheConfig,
    /// 体素格子线框视图开关：开 = 在 LDR 上叠画 SCGI 体素网格线段（与 `view` 覆盖图/方片正交，
    /// 可与任一视图并存或单独开）。不读取也不写缓存，纯几何叠加。
    pub voxel_wire: bool,
    /// 体素线框只画最细级（聚焦观察单个体素粗细；关 = 各级都画）。
    pub voxel_wire_finest_only: bool,
    /// 体素线框收缩比例（0 = 满格贴角点，0.5 = 收到体素中心为一小线段）。
    pub voxel_wire_shrink: f32,
}

impl Default for GiSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            view: 0,
            form: 0,
            normal_source: 0,
            seed: true,
            defrag_waves: 2,
            estimation: true,
            samples: 2,
            warmup: 4,
            short_hysteresis: 0.85,
            multi_bounce: true,
            budget: 262_144,
            emissive_intensity: 1.0,
            light_samples: 128,
            // 开关默认开：与 `ibl_enabled` / `estimation` 同纪律，A/B 时由 BRP 或面板关
            spatial_filter: true,
            // 大面积平面上 1.5 体素 + 1 遍去噪仍看得出块状，3.0 + 2 遍基本抹平且不糊掉几何。
            spatial_radius: 3.0,
            temporal_filter: true,
            temporal_smoothing: 0.5,
            lookup_samples: 3,
            denoise_passes: 2,
            upsample_bilinear: false,
            scgi: true,
            // 中档 = 默认参数（samples 2 / warmup 4 / 预算 26.2 万 / 3 样本 / 2 遍去噪）
            quality: GiQuality::Medium,
            patch_seeding: true,
            bounce_alloc: false,
            config: SurfaceCacheConfig::default(),
            voxel_wire: false,
            voxel_wire_finest_only: false,
            voxel_wire_shrink: 0.0,
        }
    }
}

impl GiSettings {
    /// 视图是否要画覆盖图（形态 A）。
    #[must_use]
    pub fn cover_enabled(&self) -> bool {
        self.enabled && self.view > 0 && self.form != 2
    }

    /// 视图是否要画方片（形态 B）。
    #[must_use]
    pub fn markers_enabled(&self) -> bool {
        self.enabled && self.view > 0 && self.form >= 1
    }

    /// 是否要画体素格子线框（与 `cover`/`markers` 正交；开着就画）。
    #[must_use]
    pub fn voxel_wire_enabled(&self) -> bool {
        self.enabled && self.voxel_wire
    }
}

/// 滚动释放（set0 = GI 集，无 push；线程 = 级联数 × res³）。
pub(crate) static SCROLLING_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_scrolling",
    shader: &shader_abi::SCROLLING,
    entries: &[c"cs_main"],
    sets: &[&GI_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

/// 心跳淘汰（set0 = GI 集；线程 = 池容量）。
pub(crate) static EVICTION_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_eviction",
    shader: &shader_abi::EVICTION,
    entries: &[c"cs_main"],
    sets: &[&GI_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

/// 整理（set0 = GI 集；每次 dispatch 一个 workgroup / 一波 512 条）。
pub(crate) static DEFRAG_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_defrag",
    shader: &shader_abi::DEFRAG,
    entries: &[c"cs_main"],
    sets: &[&GI_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

/// 空间滤波（set0 帧 UBO / set1 GI + 24B push；线程 = 池容量）。
///
/// 它**不受光线求交门控**：只用 buffer 与 GI UBO，任何设备都能建。
pub(crate) static SPATIAL_FILTER_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_spatial_filter",
    shader: &shader_abi::SPATIAL_FILTER,
    entries: &[c"cs_main"],
    sets: &[&FRAME_UNIFORM_SET_DESC, &GI_SET_DESC],
    push: Some(PushRange {
        stages: COMPUTE,
        size: filtering::GI_SPATIAL_FILTER_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 时域后滤波（set0 帧 UBO / set1 GI + 24B push；线程 = 池容量）。
pub(crate) static TEMPORAL_FILTER_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_temporal_filter",
    shader: &shader_abi::TEMPORAL_FILTER,
    entries: &[c"cs_main"],
    sets: &[&FRAME_UNIFORM_SET_DESC, &GI_SET_DESC],
    push: Some(PushRange {
        stages: COMPUTE,
        size: filtering::GI_TEMPORAL_FILTER_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 1/4 屏幕查表（set0 帧 UBO / set1 GI / set2 G-buffer / set3 目标 + 32B push）。
pub(crate) static SCREEN_GATHER_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_screen_gather",
    shader: &shader_abi::SCREEN_GATHER,
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GI_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &screen_gather::SCGI_TARGET_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: screen_gather::GI_SCREEN_GATHER_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 1/4 目标去噪（set0 帧 UBO / set1 G-buffer / set2 目标 + 24B push）。
pub(crate) static DENOISE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_denoise",
    shader: &shader_abi::DENOISE,
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &screen_gather::SCGI_TARGET_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: screen_gather::GI_DENOISE_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 全分辨率双边上采样（set0 帧 UBO / set1 G-buffer / set2 目标 + 24B push）。
pub(crate) static UPSAMPLE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_upsample",
    shader: &shader_abi::UPSAMPLE,
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &screen_gather::SCGI_TARGET_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: screen_gather::GI_UPSAMPLE_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 播种（set0 帧 UBO / set1 G-buffer / set2 IBL / set3 GI / set4 上一帧 1/4 屏幕辐照度 + 32B push）。
pub(crate) static PATCH_ALLOC_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_patch_alloc",
    shader: &shader_abi::PATCH_ALLOC,
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &IBL_SET_DESC,
        &GI_SET_DESC,
        &screen_gather::SCGI_TARGET_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: patch_allocation::GI_ALLOC_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// estimation（set 序 = 帧 UBO / GI 表 / 实例表 / 光线求交集 / 阴影集 / bindless）。
///
/// 只在光线求交支持且开启的机器上建管线：含 `RayQueryKHR` 的 shader 在非光线求交设备上
/// 建不了管线，塞进恒建清单会破坏"关闭 = 逐字节一致"的降级路径。
/// 光线求交集是**复用**同一份（b0 TLAS / b1 顶点池 / b2 索引池），本 shader 不声明
/// 它的 b3 调试图与 b4 统计。
pub(crate) static ESTIMATION_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_estimation",
    shader: &shader_abi::ESTIMATION,
    entries: &[c"cs_main"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GI_SET_DESC,
        &INSTANCE_SET_DESC,
        &RAY_TRACING_SET_DESC,
        &SHADOW_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
    ],
    push: None,
    color_formats: &[],
    depth_format: None,
};

/// 光源侧采样清单（set 序 = GI / 实例 / 光线求交 / bindless + 8B push）。
///
/// 与 estimation 同样只在光线求交支持的机器上建；它的交换屏障是 compute→compute，
/// 下游 estimation 同段录制，屏障随 `ComputeReadWrite` 走。
pub(crate) static LIGHT_SAMPLING_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_light_sampling",
    shader: &shader_abi::LIGHT_SAMPLING,
    entries: &[c"cs_main"],
    sets: &[
        &GI_SET_DESC,
        &INSTANCE_SET_DESC,
        &RAY_TRACING_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: estimation::GI_LIGHT_SAMPLING_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// 自发光三角形表重建（set 序 = GI / 实例 / 光线求交 / bindless + 4B push）。
///
/// 每帧重建：按对象槽展开自发光三角形，条数记进 `counters[14]`。只在光线求交支持的
/// 机器上建（顶点/索引池要带 storage）。
pub(crate) static EMISSIVE_BUILD_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_emissive_build",
    shader: &shader_abi::EMISSIVE_BUILD,
    entries: &[c"cs_main"],
    sets: &[
        &GI_SET_DESC,
        &INSTANCE_SET_DESC,
        &RAY_TRACING_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: COMPUTE,
        size: estimation::GI_EMISSIVE_BUILD_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// bounce 分配（set0 = GI 集；线程 = 请求上限，实际条数取 `counters[11]`）。
///
/// 录在 estimation 之后：同帧消费它写下的请求，新 patch 下一帧起参与估计。
pub(crate) static BOUNCE_ALLOC_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_bounce_alloc",
    shader: &shader_abi::BOUNCE_ALLOC,
    entries: &[c"cs_main"],
    sets: &[&GI_SET_DESC],
    push: None,
    color_formats: &[],
    depth_format: None,
};

/// 覆盖图（形态 A）：全屏三角形，颜色附件 = LDR 目标；16B push（视图/法线来源/宽高）。
pub(crate) static PATCH_VIEW_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_patch_view",
    shader: &shader_abi::PATCH_VIEW,
    entries: &[c"vs_main", c"fs_cover"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &GI_SET_DESC,
        // 视图 14/15 读 SCGI 全分辨率辐照度（与合成 pass 同一个采样集）
        &screen_gather::SCGI_SAMPLE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: crate::render::core::binding::set_layout::stages(&[
            vk::ShaderStageFlags::VERTEX,
            vk::ShaderStageFlags::FRAGMENT,
        ]),
        size: patch_view::GI_VIEW_PUSH_SIZE,
    }),
    color_formats: &[LDR_FORMAT],
    depth_format: None,
};

/// 方片（形态 B）：实例化 6 顶点 × 池容量，人工深度测试；同一份 sets/push。
pub(crate) static PATCH_MARKER_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_patch_marker",
    shader: &shader_abi::PATCH_VIEW,
    entries: &[c"vs_marker", c"fs_marker"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &GI_SET_DESC,
    ],
    push: Some(PushRange {
        stages: crate::render::core::binding::set_layout::stages(&[
            vk::ShaderStageFlags::VERTEX,
            vk::ShaderStageFlags::FRAGMENT,
        ]),
        size: patch_view::GI_VIEW_PUSH_SIZE,
    }),
    color_formats: &[LDR_FORMAT],
    depth_format: None,
};

/// 体素格子线框视图：LINE_LIST（没有顶点 buffer，VS 用 instance/vertex_index 生成线段），
/// alpha 混合，人工深度测试。画在 ⑧ 段 LDR 目标上，与 patch 覆盖图同一时机。
pub(crate) static VOXEL_WIRE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "gi_voxel_wire",
    shader: &shader_abi::VOXEL_WIRE,
    entries: &[c"vs_wire", c"fs_wire"],
    sets: &[
        &FRAME_UNIFORM_SET_DESC,
        &GBUFFER_SAMPLED_SET_DESC,
        &GI_SET_DESC,
    ],
    push: Some(PushRange {
        stages: crate::render::core::binding::set_layout::stages(&[
            vk::ShaderStageFlags::VERTEX,
            vk::ShaderStageFlags::FRAGMENT,
        ]),
        size: patch_view::VOXEL_WIRE_PUSH_SIZE,
    }),
    color_formats: &[LDR_FORMAT],
    depth_format: None,
};

/// 体素线框的图形管线（LINE_LIST + alpha 混合 + 人工深度测试）。
///
/// 不复用 [`FullscreenPipeline`]：后者固定 TRIANGLE_LIST、关混合，线段装配与混合语义都不同。
#[derive(bevy::prelude::Resource)]
pub struct VoxelWirePipeline {
    handle: crate::render::core::pipeline::graphics::PipelineHandle,
}

impl VoxelWirePipeline {
    /// 按 [`VOXEL_WIRE_PIPELINE`] 建管线（骨架见 `PipelineDesc::build`）。
    ///
    /// # Errors
    /// 配方对账不过，或 layout / shader module / pipeline 任一创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        VOXEL_WIRE_PIPELINE.build(ctx, layouts, |layout, stages| unsafe {
            Self::create_pipeline(ctx, layout, stages)
        })
    }

    /// # Safety
    /// `layout` 与 `stages` 里的 module 须为合法句柄。
    unsafe fn create_pipeline(
        ctx: &Context,
        layout: vk::PipelineLayout,
        stages: &[vk::PipelineShaderStageCreateInfo<'_>],
    ) -> Result<Self> {
        let device = &ctx.device;
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::LINE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        // 深度测试/写都关：深度在片元里人工比较（LDR 目标没有深度附件，VUID-08914）
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default();
        // 普通 alpha 混合：color = SRC·SRC_ALPHA + DST·(1−SRC_ALPHA)
        let blend_attachment = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachment);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let mut rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(VOXEL_WIRE_PIPELINE.color_formats)
            .depth_attachment_format(vk::Format::UNDEFINED);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth_stencil)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic_info)
            .layout(layout)
            .push_next(&mut rendering_info);
        let pipeline = create_graphics_pipeline(device, &info)?;
        Ok(Self {
            handle: crate::render::core::pipeline::graphics::PipelineHandle::new(
                device,
                layout,
                pipeline,
                VOXEL_WIRE_PIPELINE.sets,
            ),
        })
    }

    /// 录制句柄（帧输入束携带）。
    #[must_use]
    pub fn wire(&self) -> crate::render::core::record::graphics::PipelineRef {
        self.handle.rec()
    }
}

/// 表面缓存的十六条管线（进程级；estimation 等四条只在光线求交支持的机器上建）。
#[derive(bevy::prelude::Resource)]
pub struct GiPipelines {
    scrolling: ComputePipeline,
    eviction: ComputePipeline,
    defrag: ComputePipeline,
    alloc: ComputePipeline,
    estimation: Option<ComputePipeline>,
    light_sampling: Option<ComputePipeline>,
    emissive_build: Option<ComputePipeline>,
    bounce_alloc: Option<ComputePipeline>,
    spatial_filter: ComputePipeline,
    temporal_filter: ComputePipeline,
    screen_gather: ComputePipeline,
    denoise: ComputePipeline,
    upsample: ComputePipeline,
    cover: FullscreenPipeline,
    marker: FullscreenPipeline,
    // 体素线框：LINE_LIST + alpha 混合，单独一条图形管线
    wire: VoxelWirePipeline,
}

impl GiPipelines {
    /// `ray_tracing` = 本机支持并开启了光线求交：只决定 estimation / light_sampling /
    /// emissive_build / bounce_alloc 四条管线建不建（其余恒建）。
    ///
    /// # Errors
    /// 配方对账不过或管线创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts, ray_tracing: bool) -> Result<Self> {
        let estimation = ray_tracing
            .then(|| ComputePipeline::new(ctx, &ESTIMATION_PIPELINE, layouts))
            .transpose()?;
        let light_sampling = ray_tracing
            .then(|| ComputePipeline::new(ctx, &LIGHT_SAMPLING_PIPELINE, layouts))
            .transpose()?;
        let emissive_build = ray_tracing
            .then(|| ComputePipeline::new(ctx, &EMISSIVE_BUILD_PIPELINE, layouts))
            .transpose()?;
        let bounce_alloc = ray_tracing
            .then(|| ComputePipeline::new(ctx, &BOUNCE_ALLOC_PIPELINE, layouts))
            .transpose()?;
        let spatial_filter = ComputePipeline::new(ctx, &SPATIAL_FILTER_PIPELINE, layouts)?;
        let temporal_filter = ComputePipeline::new(ctx, &TEMPORAL_FILTER_PIPELINE, layouts)?;
        let screen_gather = ComputePipeline::new(ctx, &SCREEN_GATHER_PIPELINE, layouts)?;
        let denoise = ComputePipeline::new(ctx, &DENOISE_PIPELINE, layouts)?;
        let upsample = ComputePipeline::new(ctx, &UPSAMPLE_PIPELINE, layouts)?;
        Ok(Self {
            scrolling: ComputePipeline::new(ctx, &SCROLLING_PIPELINE, layouts)?,
            eviction: ComputePipeline::new(ctx, &EVICTION_PIPELINE, layouts)?,
            defrag: ComputePipeline::new(ctx, &DEFRAG_PIPELINE, layouts)?,
            alloc: ComputePipeline::new(ctx, &PATCH_ALLOC_PIPELINE, layouts)?,
            estimation,
            light_sampling,
            emissive_build,
            bounce_alloc,
            spatial_filter,
            temporal_filter,
            screen_gather,
            denoise,
            upsample,
            cover: FullscreenPipeline::new(ctx, &PATCH_VIEW_PIPELINE, layouts)?,
            marker: FullscreenPipeline::new(ctx, &PATCH_MARKER_PIPELINE, layouts)?,
            wire: VoxelWirePipeline::new(ctx, layouts)?,
        })
    }

    #[must_use]
    pub fn scrolling(&self) -> ComputeHandles {
        self.scrolling.handles()
    }

    #[must_use]
    pub fn eviction(&self) -> ComputeHandles {
        self.eviction.handles()
    }

    #[must_use]
    pub fn defrag(&self) -> ComputeHandles {
        self.defrag.handles()
    }

    #[must_use]
    pub fn alloc(&self) -> ComputeHandles {
        self.alloc.handles()
    }

    /// estimation 的录制句柄（None = 本机不支持光线求交）。
    #[must_use]
    pub fn estimation(&self) -> Option<ComputeHandles> {
        self.estimation.as_ref().map(ComputePipeline::handles)
    }

    /// 空间滤波的录制句柄（恒有：不依赖光线求交）。
    #[must_use]
    pub fn spatial_filter(&self) -> ComputeHandles {
        self.spatial_filter.handles()
    }

    /// 时域后滤波的录制句柄（恒有：不依赖光线求交）。
    #[must_use]
    pub fn temporal_filter(&self) -> ComputeHandles {
        self.temporal_filter.handles()
    }

    /// 1/4 屏幕查表的录制句柄（恒有：不依赖光线求交）。
    #[must_use]
    pub fn screen_gather(&self) -> ComputeHandles {
        self.screen_gather.handles()
    }

    /// 1/4 目标去噪的录制句柄。
    #[must_use]
    pub fn denoise(&self) -> ComputeHandles {
        self.denoise.handles()
    }

    /// 全分辨率上采样的录制句柄。
    #[must_use]
    pub fn upsample(&self) -> ComputeHandles {
        self.upsample.handles()
    }

    /// 光源侧采样清单的录制句柄（None = 本机不支持光线求交）。
    #[must_use]
    pub fn light_sampling(&self) -> Option<ComputeHandles> {
        self.light_sampling.as_ref().map(ComputePipeline::handles)
    }

    /// 自发光三角形表重建的录制句柄（None = 本机不支持光线求交）。
    #[must_use]
    pub fn emissive_build(&self) -> Option<ComputeHandles> {
        self.emissive_build.as_ref().map(ComputePipeline::handles)
    }

    /// bounce 分配的录制句柄（None = 本机不支持光线求交）。
    #[must_use]
    pub fn bounce_alloc(&self) -> Option<ComputeHandles> {
        self.bounce_alloc.as_ref().map(ComputePipeline::handles)
    }

    #[must_use]
    pub fn cover(&self) -> crate::render::core::record::graphics::PipelineRef {
        self.cover.rec()
    }

    #[must_use]
    pub fn marker(&self) -> crate::render::core::record::graphics::PipelineRef {
        self.marker.rec()
    }

    #[must_use]
    pub fn wire(&self) -> crate::render::core::record::graphics::PipelineRef {
        self.wire.wire()
    }
}

/// ④.5 段录制束（GI 关 = None，整段跳过）。
pub struct GiFrameDraw {
    /// 滚动释放（只在级联偏移变化的帧为 Some）。
    pub scrolling: Option<ComputeHandles>,
    /// 滚动 dispatch 组数（级联数 × res³ / 64）。
    pub scrolling_groups: u32,
    /// 心跳淘汰。
    pub eviction: ComputeHandles,
    pub eviction_groups: u32,
    /// 整理（每帧 `defrag_waves` 次、每次一个 workgroup 串行推进续扫游标）。
    pub defrag: ComputeHandles,
    pub defrag_waves: u32,
    /// 屏幕播种（播种关 / 无相机的帧为 None）。
    pub alloc: Option<GiAllocDraw>,
    /// 自发光三角形表重建（估计关 / 无光线求交的帧为 None；每帧重建）。
    pub emissive_build: Option<GiEmissiveBuildDraw>,
    /// 光源侧采样清单（估计关 / 无灯 / 无光线求交的帧为 None）。
    pub light_sampling: Option<GiLightSampleDraw>,
    /// estimation（估计关 / 无光线求交 / 无实例的帧为 None）。
    pub estimation: Option<GiEstimationDraw>,
    /// bounce 分配（估计关 / 多跳关 / 无光线求交的帧为 None）。
    pub bounce_alloc: Option<GiBounceAllocDraw>,
    /// 空间滤波（估计关的帧为 None；开关关时仍在，push 置 0 做直拷）。
    pub spatial_filter: Option<GiSpatialFilterDraw>,
    /// 时域后滤波（跟空间滤波同生灭；开关关时仍在，push 置 0 做直拷）。
    pub temporal_filter: Option<GiTemporalFilterDraw>,
    /// 1/4 屏幕查表（时域滤波之后；目标还没建好或没有相机时为 None）。
    pub screen_gather: Option<GiScreenGatherDraw>,
    /// 1/4 目标去噪（遍数 0 或没有查表时为 None；多遍按 A↔B 交替录）。
    pub denoise: Vec<GiDenoiseDraw>,
    /// 全分辨率上采样（跟查表同生灭）。
    pub upsample: Option<GiUpsampleDraw>,
    /// 本帧槽 GI 集（回收三件与播种共绑）。
    pub gi_set: DescSet,
    /// ⑧ 段调试视图（关 / 视图 0 为 None）。
    pub view: Option<GiViewDraw>,
}

impl GiFrameDraw {
    /// 录 ④.5 段：scrolling → eviction → defrag × waves → alloc，末道 compute→片元屏障。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        if let Some(scrolling) = &self.scrolling {
            scrolling.record(
                device,
                cb,
                &[self.gi_set],
                &[],
                self.scrolling_groups,
                Handoff::ComputeReadWrite,
            );
        }
        self.eviction.record(
            device,
            cb,
            &[self.gi_set],
            &[],
            self.eviction_groups,
            Handoff::ComputeReadWrite,
        );
        for _ in 0..self.defrag_waves {
            self.defrag.record(
                device,
                cb,
                &[self.gi_set],
                &[],
                1,
                Handoff::ComputeReadWrite,
            );
        }
        if let Some(alloc) = &self.alloc {
            alloc.record(device, cb, self.gi_set);
        }
        // 自发光表重建 → 清单 → estimation（后两者都读前者的产出）
        if let Some(emissive_build) = &self.emissive_build {
            emissive_build.record(device, cb);
        }
        if let Some(light_sampling) = &self.light_sampling {
            light_sampling.record(device, cb);
        }
        // 播种之后、段末屏障之前——estimation 读本帧刚刷新/分配的 patch 几何
        if let Some(estimation) = &self.estimation {
            estimation.record(device, cb);
        }
        // 同帧消费 estimation 写下的分配请求（新 patch 下一帧起参与估计）
        if let Some(bounce_alloc) = &self.bounce_alloc {
            bounce_alloc.record(device, cb);
        }
        // 空间滤波读本帧 estimation 的输出，写独立的 filtered 表（不原地改）
        if let Some(spatial_filter) = &self.spatial_filter {
            spatial_filter.record(device, cb);
        }
        // 时域后滤波读 A（本帧空间输出）与上一帧的 B，写 B
        if let Some(temporal_filter) = &self.temporal_filter {
            temporal_filter.record(device, cb);
        }
        // 1/4 屏幕查表读 B，写两张 1/4 目标（P0 组）
        if let Some(screen_gather) = &self.screen_gather {
            screen_gather.record(device, cb);
        }
        // 去噪多遍（每遍读一组写另一组，靠描述符集换方向）
        for denoise in &self.denoise {
            denoise.record(device, cb);
        }
        // 全分辨率双边上采样 → `scgi_irradiance`
        if let Some(upsample) = &self.upsample {
            upsample.record(device, cb);
        }
        // 缓存表 compute 写 → ⑧ 段片元读（视图）与合成片元查表
        unsafe { Handoff::ComputeFragmentRead.barrier().record(device, cb) };
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    /// 默认静止信号（场景干净、灯不变、环境不变、无重烘）。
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
        }
    }

    /// 先喂一帧把 `prev_env`/`prev_light_writes` 打上底（首帧必然是"变了"）。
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

    #[test]
    fn freeze_requires_the_full_static_run() {
        let mut state = GiGateState::default();
        let primed = prime(&mut state);
        // 首帧没有基线可比，环境/灯光都算"变了"，不能算静止帧。
        assert!(!primed.env_static);
        assert!(!primed.light_static);
        assert_eq!(primed.static_frames, 0);
        assert!(!primed.frozen);

        // 差一帧不冻结。
        let mut s = state;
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
            assert!(!snap.frozen, "static_frames={}", snap.static_frames);
        }
        assert_eq!(s.static_frames, STATIC_FRAMES_TO_FREEZE - 1);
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
        assert!(snap.converged);
        assert!(snap.frozen);
    }

    #[test]
    fn every_signal_blocks_freezing_and_resets_the_run() {
        // 相机一动，连续静止计数立刻清零。
        for (label, mutate) in [
            ("相机移动", 0u8),
            ("场景脏", 1),
            ("灯光变化", 2),
            ("环境变化", 3),
            ("环境重烘", 4),
        ] {
            let mut s = GiGateState::default();
            prime(&mut s);
            for _ in 1..=STATIC_FRAMES_TO_FREEZE {
                let _ = step_gi_gate(
                    &mut s,
                    GiGateConfig::default(),
                    still_signals(),
                    true,
                    true,
                    false,
                    0,
                );
            }
            assert!(
                s.static_frames >= STATIC_FRAMES_TO_FREEZE,
                "{label} 前置未收敛"
            );
            // 触发一次失效信号。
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
                _ => {
                    signals.env_bake = true;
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
            assert_eq!(snap.static_frames, 0, "{label} 未清零连续静止计数");
            assert!(!snap.frozen, "{label} 之后仍冻结");
        }
    }

    #[test]
    fn history_and_debug_view_gate_the_freeze_but_keep_the_run() {
        // 历史没就绪（resize/首帧）不能冻结，但连续静止计数照常累计。
        let mut s = GiGateState::default();
        prime(&mut s);
        for _ in 1..=STATIC_FRAMES_TO_FREEZE {
            let _ = step_gi_gate(
                &mut s,
                GiGateConfig::default(),
                still_signals(),
                true,
                false, // history_ready = false
                false,
                0,
            );
        }
        assert!(s.static_frames >= STATIC_FRAMES_TO_FREEZE);
        assert!(!s.frozen, "历史未就绪时不得冻结");

        // 历史一就绪立刻冻结（不需要重新累计）。
        let snap = step_gi_gate(
            &mut s,
            GiGateConfig::default(),
            still_signals(),
            true,
            true,
            false,
            0,
        );
        assert!(snap.frozen);
        assert!(snap.history_ready);

        // 调试视图逐帧在变，恒不冻结。
        let mut d = GiGateState::default();
        prime(&mut d);
        for _ in 1..=STATIC_FRAMES_TO_FREEZE {
            let _ = step_gi_gate(
                &mut d,
                GiGateConfig::default(),
                still_signals(),
                true,
                true,
                false,
                0,
            );
        }
        let snap = step_gi_gate(
            &mut d,
            GiGateConfig::default(),
            still_signals(),
            true,
            true,
            true, // debug_view
            0,
        );
        assert!(snap.debug_view);
        assert!(!snap.frozen, "调试视图开着时不得冻结");
    }

    #[test]
    fn disabled_config_never_freezes() {
        let config = GiGateConfig {
            enabled: false,
            refresh_interval: 0,
        };
        let mut s = GiGateState::default();
        let _ = step_gi_gate(&mut s, config, still_signals(), true, true, false, 0);
        for i in 1..=(STATIC_FRAMES_TO_FREEZE * 2) {
            let snap = step_gi_gate(&mut s, config, still_signals(), true, true, false, i);
            assert!(!snap.frozen, "门控关时第 {i} 帧冻结了");
            assert_eq!(snap.skipped_total, 0);
        }
    }

    #[test]
    fn refresh_interval_forces_a_periodic_full_frame() {
        let config = GiGateConfig {
            enabled: true,
            refresh_interval: 4,
        };
        let mut s = GiGateState::default();
        let _ = step_gi_gate(&mut s, config, still_signals(), true, true, false, 0);
        for _ in 1..=STATIC_FRAMES_TO_FREEZE {
            let _ = step_gi_gate(&mut s, config, still_signals(), true, true, false, 1);
        }
        // 冻结 4 帧后第 5 帧必须放行一次全量。
        let mut frozen_run = 0;
        let mut forced = 0;
        for i in 0..20u32 {
            let snap = step_gi_gate(&mut s, config, still_signals(), true, true, false, 100 + i);
            if snap.frozen {
                frozen_run += 1;
            } else {
                assert_eq!(
                    snap.frames_since_full, 0,
                    "非冻结帧的 frames_since_full 必须清零"
                );
                forced += 1;
                frozen_run = 0;
            }
            assert!(frozen_run <= config.refresh_interval);
        }
        // 20 帧里应有若干次强制刷新，而不是一路冻结到底。
        assert!(forced > 0, "refresh_interval 没有触发任何全量帧");
        assert!(s.skipped_total > 0);
    }

    #[test]
    fn zero_interval_skips_forever_after_convergence() {
        let mut s = GiGateState::default();
        prime(&mut s);
        for i in 1..=(STATIC_FRAMES_TO_FREEZE + 50) {
            let _ = step_gi_gate(
                &mut s,
                GiGateConfig::default(),
                still_signals(),
                true,
                true,
                false,
                i,
            );
        }
        // 收敛后一直冻结：跳过计数持续增长、frames_since_full 一直走高。
        assert!(s.frozen);
        assert!(s.skipped_total > 40, "跳过计数 {}", s.skipped_total);
        assert!(s.frames_since_full > 40);
    }

    #[test]
    fn last_full_frame_tracks_only_full_frames() {
        let mut s = GiGateState::default();
        prime(&mut s);
        let mut last = 0u32;
        for i in 1..=(STATIC_FRAMES_TO_FREEZE + 10) {
            let snap = step_gi_gate(
                &mut s,
                GiGateConfig::default(),
                still_signals(),
                true,
                true,
                false,
                i,
            );
            if snap.frozen {
                // 冻结帧不得伪报成"最后一次全量帧"。
                assert_eq!(snap.last_full_frame, last);
            } else {
                last = i;
                assert_eq!(snap.last_full_frame, last);
            }
        }
        assert!(s.frozen);
        assert!(last > 0);
        // 冻结发生在连续静止计数刚好到阈值的那一帧——那一帧本身已经是跳过帧，
        // 所以最后一次全量帧是它的前一帧。
        assert_eq!(
            s.last_full_frame,
            STATIC_FRAMES_TO_FREEZE - 1,
            "最后一次全量帧应为收敛前最后一帧"
        );
    }

    #[test]
    fn env_key_is_bit_exact() {
        let a = GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1; 4]);
        assert_eq!(a, GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1; 4]));
        // 一个 bit 的差也算变。
        let mut tiny = [1.0f32; 4];
        tiny[0] = f32::from_bits(1.0f32.to_bits() + 1);
        assert_ne!(a, GiEnvKey::new([0.0, 1.0, 0.0, 0.0], tiny, [0.1; 4]));
        assert_ne!(
            a,
            GiEnvKey::new([0.0, 1.0, 0.0, 0.0], [1.0; 4], [0.1, 0.1, 0.1, 0.2])
        );
    }

    #[test]
    fn gate_config_parses_env_overrides() {
        // 纯函数：不碰进程环境，避免与其它单测串行/并行地互相踩。
        assert_eq!(parse_gate_config(None, None), GiGateConfig::default());
        assert_eq!(
            parse_gate_config(Some("1"), Some("0")),
            GiGateConfig::default()
        );

        let off = parse_gate_config(Some("0"), Some("8"));
        assert!(!off.enabled);
        assert_eq!(off.refresh_interval, 8);
        for raw in ["false", "off", " 0 "] {
            assert!(!parse_gate_config(Some(raw), None).enabled, "{raw}");
        }
        for raw in ["1", "true", "on", " 1 "] {
            assert!(parse_gate_config(Some(raw), None).enabled, "{raw}");
        }
        // 非法/缺失一律回默认，不静默改成别的值。
        assert!(parse_gate_config(Some("不是开关"), None).enabled);
        assert_eq!(
            parse_gate_config(None, Some("不是数字")).refresh_interval,
            FROZEN_REFRESH_DEFAULT
        );
    }
}
