//! G-buffer：不透明物体几何属性附件与写入管线。
//!
//! - **九段位置**：④（不透明场景绘制，② 可见性链与 ③ 阴影深度之后、④.5 GI/SSAO 与 ⑤ 合成之前）。
//! - **输入 / 输出**：读 bindless 纹理表 + 帧 UBO + 实例表 + indirect 命令环；写 albedo /
//!   normal / matparam / emissive 四个颜色附件与 reverse-Z 深度，同时持有 ⑤ 合成写入的 HDR 中间目标与采样集。
//! - **关档策略**：主渲染链必经段（无开关）；空场（`indirect_count == 0`）跳过 draw，附件清空照常录制。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `gbuffer_gpu.rs` | `GBufferStage` / `GBufferGpu` 运行时自治包（初始化 / resize） |
//! | `gbuffer_targets.rs` | 四张 G-buffer 附件、HDR 中间目标与采样描述符集 |
//! | `gbuffer_pipeline.rs` | 不透明写入图形管线（reverse-Z、无背面剔除） |

pub mod gbuffer_gpu;
pub(crate) mod gbuffer_pipeline;
pub(crate) mod gbuffer_targets;

pub use self::gbuffer_gpu::{GBufferGpu, GBufferStage};
