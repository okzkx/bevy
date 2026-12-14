//! 屏幕空间环境光遮蔽（SSAO）——半分辨率 SSAO + 深度感知双边上采样。
//!
//! - **九段位置**：④.6（G-buffer 与 SCGI 之后、⑤ 合成之前）；AO 只乘环境项（IBL 漫反射 +
//!   常量 ambient），不乘直射、不乘 SCGI 替换项。
//! - **输入 / 输出**：读帧 UBO + G-buffer 采样集；写半分辨率 / 全分辨率 `R32_SFLOAT` AO 图，
//!   合成 pass 第 7 集经 `SSAO_SAMPLE_SET_DESC` 采样全分辨率 AO。
//! - **关档策略**：`SsaoSettings::enabled == false` 时不录任何 dispatch 与屏障，合成改绑 1×1
//!   白 dummy（值 1.0），管线布局恒定且画面逐字节等价。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `ssao_settings.rs` | `SsaoSettings`、合法/UI 范围常量、`apply_patch` 单一校验源 |
//! | `ssao_gpu.rs` | `SsaoStage` / `SsaoGpu` 运行时自治包（初始化 / resize / prepare / on_submitted） |
//! | `ssao_port.rs` | 对外窄控制面（设置应用 / 1/16 抽样统计 / 全图回读） |
//! | `ssao_pipelines.rs` | 两条 compute 管线（`SSAO_PIPELINE` / `SSAO_UPSAMPLE_PIPELINE`） |
//! | `ssao_frame_draw.rs` | 一帧的 SSAO 录制束 |
//! | `ssao_targets.rs` | 半/全分辨率 AO 图、1×1 白 dummy 与描述符集 |

mod ssao_frame_draw;
mod ssao_gpu;
mod ssao_pipelines;
mod ssao_port;
mod ssao_settings;
pub(crate) mod ssao_targets;

pub use self::ssao_frame_draw::SsaoFrameDraw;
pub use self::ssao_gpu::{SsaoGpu, SsaoStage};
pub use self::ssao_port::{
    apply_ssao_settings, read_ssao_dump, read_ssao_stats, SsaoDumpData, SsaoStatsSnapshot,
};
pub use self::ssao_settings::{
    SsaoSettings, SsaoSettingsPatch, SSAO_BIAS_RANGE, SSAO_INTENSITY_RANGE, SSAO_RADIUS_MAX,
    SSAO_STEPS_RANGE, SSAO_UI_BIAS_RANGE, SSAO_UI_INTENSITY_RANGE, SSAO_UI_RADIUS_RANGE,
};

pub(crate) use self::ssao_pipelines::{SSAO_PIPELINE, SSAO_UPSAMPLE_PIPELINE};
