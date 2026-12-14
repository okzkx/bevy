//! 环境光照（IBL）：物理天空 → 环境 cubemap → SH-L2 / GlobalProbe 漫反射 + GGX 预滤波高光。
//!
//! - **九段位置**：② 前置烘焙（仅脏帧录捕获/投影/预滤波；DFG LUT 仅首次生成）；⑤ 合成与 ⑤.5 透明前向恒绑采样集。
//! - **输入 / 输出**：读帧 UBO（含天空参数与太阳方向）；写进程级环境 cubemap、SH-L2 系数、GlobalProbe 16 桶与 DFG LUT。
//! - **关档策略**：`IblSettings::enabled == false` 时不录烘焙链（零 dispatch），合成与透明回到
//!   `albedo · ambient_color`，与无 IBL 基线逐位一致；描述符集仍恒绑合法占位。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片、`IblSettings`、自报追踪与帧录制束 |
//! | `environment.rs` | `IblEnvironment` 进程级 GPU 资源族、烘焙计划与录制链 |
//! | `ibl_port.rs` | 对外窄控制面（设置校验 / `ibl_stats` / `ibl_census` 回读） |
//! | `octahedral.rs` | 八面体 4×4 方向桶编码纯函数（与 GI 共享） |

mod environment;
pub mod ibl_port;
pub(crate) mod octahedral;

pub use self::ibl_port::{apply_ibl_settings, read_ibl_census, read_ibl_stats, IblCensusParams};

use ash::{vk, Device};

use crate::render::core::binding::set_layout::DescSet;
use crate::render::stats::frame_trace::SegmentOutcome;

pub use environment::half_to_f32;
pub use environment::{
    IblBakeInput, IblBakePlan, IblEnvironment, IBL_CUBE_MIPS, IBL_PROBE_BUCKETS,
    IBL_PROBE_BUFFER_SIZE, IBL_PROBE_RESOLUTION, IBL_SH_BUFFER_SIZE, IBL_STATS_BUFFER_SIZE,
    IBL_STATS_FLOATS,
};
pub(crate) use environment::{
    BRDF_LUT_PIPELINE, GLOBAL_PROBE_PIPELINE, IBL_CAPTURE_SET_DESC, IBL_DFG_SET_DESC,
    IBL_GLOBAL_PROBE_SET_DESC, IBL_PREFILTER_SET_DESC, IBL_SET_DESC, IBL_SH_CHECK_SET_DESC,
    IBL_SH_PROJECT_SET_DESC, IBL_SH_REDUCE_SET_DESC, PREFILTER_PIPELINE, SH_CHECK_PIPELINE,
    SH_PROJECT_PIPELINE, SH_REDUCE_PIPELINE, SKY_CAPTURE_PIPELINE,
};

/// IBL 漫反射编码：SH-L2（默认）。
pub const IBL_MODE_SH_L2: u32 = 0;
/// IBL 漫反射编码：GlobalProbe 16 桶（与 patch 同格式的兜底编码）。
pub const IBL_MODE_PROBE16: u32 = 1;

/// 环境光照设置（宿主真源；BRP `ibl_set` 与帧 UBO 同源）。
#[derive(bevy::prelude::Resource)]
pub struct IblSettings {
    /// IBL 开关：关 = 不录捕获链、合成/透明回 `albedo · ambient_color`（逐位一致）。
    /// 默认开（默认画质档位）；关闭后仍保持不经 IBL 的环境基线。
    pub enabled: bool,
    /// IBL 强度倍数（漫反射与高光同乘）。
    pub intensity: f32,
    /// 漫反射编码（帧 UBO `ibl_mode`）：[`IBL_MODE_SH_L2`] 或 [`IBL_MODE_PROBE16`]。
    pub mode: u32,
}

impl IblSettings {
    /// 自报本帧 IBL 追踪结论（开关关 → Disabled；开且无待烘焙 → RecordedNote）。
    #[must_use]
    pub fn trace_outcome(&self, has_bake: bool) -> SegmentOutcome {
        if !self.enabled {
            SegmentOutcome::Disabled("IblSettings.enabled=false")
        } else if has_bake {
            SegmentOutcome::Recorded
        } else {
            SegmentOutcome::RecordedNote("本帧仅应用（无待烘焙）")
        }
    }
}

impl Default for IblSettings {
    fn default() -> Self {
        // 默认开：默认画质档位；A/B 仍可关回环境基线。
        Self {
            enabled: true,
            intensity: 1.0,
            mode: IBL_MODE_SH_L2,
        }
    }
}

/// 一帧 IBL 的录制输入束（draw_frame 组装，record_frame 消费）。
///
/// `bake` 为 `None` = 本帧不重烘（② 段整段跳过、零屏障）；`set` 恒有——合成与透明
/// 前向的管线布局恒声明 group 4，即使 IBL 关也要绑一个合法集。
pub struct IblFrameDraw<'a> {
    /// 本帧烘焙计划 + 资源族（None = 不录）。
    pub bake: Option<IblBakeDraw<'a>>,
    /// 合成/透明前向的 IBL 描述符集（恒绑）。
    pub set: DescSet,
}

impl IblFrameDraw<'_> {
    /// ② 段：录烘焙链（捕获 → SH 投影/归约/自检 → 预滤波；DFG LUT 只首次）。
    pub fn record_bake(&self, device: &Device, cb: vk::CommandBuffer, slot: usize) {
        if let Some(bake) = &self.bake {
            bake.env.record_bake(device, cb, slot, bake.plan);
        }
    }
}

/// 一帧烘焙的录制束：资源族 + 计划。
pub struct IblBakeDraw<'a> {
    pub env: &'a IblEnvironment,
    pub plan: IblBakePlan,
}
