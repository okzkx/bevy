//! SSAO 的两条 compute 管线：半分辨率 AO 与深度感知上采样。
//!
//! 两条管线都按「帧 UBO → G-buffer 采样集 → AO storage 集」的固定集序建布局，
//! 各带一段 push（参数面，见 shader 里的 `PushSsao` / `PushUpsample`）；合成 pass
//! 另用 [`SSAO_SAMPLE_SET_DESC`] 读全分辨率 AO，所以 AO 图必须既能 storage 写也能
//! sampled 读（见 `ssao_targets`）。

mod ssao_frame_draw;
mod ssao_pipelines;

pub use self::ssao_frame_draw::SsaoFrameDraw;
pub use self::ssao_pipelines::SsaoPipelines;

pub(crate) use self::ssao_pipelines::{SSAO_PIPELINE, SSAO_UPSAMPLE_PIPELINE};
