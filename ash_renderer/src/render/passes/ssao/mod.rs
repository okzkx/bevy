//! 环境光遮蔽：半分辨率 SSAO + 深度感知上采样，AO 只乘环境项。
//!
//! 关档（[`SsaoSettings::enabled`] 为 `false`）时不录 SSAO 段，合成 pass 绑 1×1 白
//! dummy，AO 乘 1.0 逐字节恒等；管线与集序始终不变。
//!
//! 两条 compute 管线（[`SSAO_PIPELINE`] / [`SSAO_UPSAMPLE_PIPELINE`]）都按
//! 「帧 UBO → G-buffer 采样集 → AO storage 集」的固定集序建布局，各带一段 push
//!（参数面，见 shader 里的 `PushSsao` / `PushUpsample`）；合成 pass 另用
//! `SSAO_SAMPLE_SET_DESC` 读全分辨率 AO，所以 AO 图必须既能 storage 写也能 sampled
//! 读（见 `ssao_targets`）。
//!
//! | 文件 | 内容 |
//! |---|---|
//! | `mod.rs` | 设置与模块出口 |
//! | `ssao_pipelines.rs` | 两条 compute 管线 |
//! | `ssao_frame_draw.rs` | 一帧的 SSAO 录制束 |
//! | `ssao_targets.rs` | 半/全分辨率 AO 图、关档 dummy、描述符集 |

use bevy::prelude::Resource;

mod ssao_frame_draw;
mod ssao_pipelines;
pub mod ssao_targets;

pub use self::ssao_frame_draw::SsaoFrameDraw;
pub use self::ssao_pipelines::SsaoPipelines;

pub(crate) use self::ssao_pipelines::{SSAO_PIPELINE, SSAO_UPSAMPLE_PIPELINE};

/// SSAO 设置（BRP `ssao_set` 与 overlay 面板共用同一份）。
#[derive(Resource)]
pub struct SsaoSettings {
    /// 总开关。默认开（默认画质档位）；关档时画面与没接 SSAO 逐字节一致。
    pub enabled: bool,
    /// 采样半球半径（米）。采样在世界空间做，所以是场景尺度而非屏幕像素。
    pub radius_m: f32,
    /// 深度偏置（米）：比这更近的遮挡算自遮挡，忽略。
    pub bias: f32,
    /// 强度：`ao = saturate(1.0 - intensity * occlusion)`。
    pub intensity: f32,
    /// 半球内的步数（4 个方向 × steps 个样本）。
    ///
    /// 默认 3（12 样本）是 release 实测下的预算选择：默认机位 RTX 2060 上
    /// `ssao_ms` p50 0.279（≤0.3 ms 预算）；给到 4 会到 0.317、超出预算，
    /// 但画质差异很小（整帧 mean_ao 0.9267 vs 0.9267、dark 10.2% vs 9.9%），
    /// 想更干净可以在面板/BRP 里调到 4~8 自己承担帧时间。
    pub steps: u32,
    /// 全分辨率诊断模式：AO 直接按全分辨率算、跳过上采样。
    ///
    /// 只给「半 vs 全分辨率」对照与读图取证用；默认关，正常渲染走
    /// 半分辨率 + 双边上采样。关档时该项无意义。
    pub full_res: bool,
    /// 冻结旋转核（诊断）：所有像素都用同一相位，半/全两种模式在偶数像素上的采样
    /// 方向就完全一致，从而把「上采样误差」与「IGN 抖动噪声」分开。
    pub freeze_rotation: bool,
}

impl Default for SsaoSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            radius_m: 0.5,
            bias: 0.02,
            intensity: 1.0,
            steps: 3,
            full_res: false,
            freeze_rotation: false,
        }
    }
}
