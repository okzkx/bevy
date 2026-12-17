//! G-buffer：不透明物体几何属性附件、写入管线与 ④ 段录制束（轻量自治包，省略空目录）。
//!
//! - **三层归属**：层 1 · 骨架核心（延迟管线不透明几何主干）。
//! - **帧阶段位置**：④ 几何 G-buffer（③ 阴影深度之后、`[挂点 PreLighting]` 与 ⑤ 屏幕前光照之前）。
//! - **输入 / 输出**：读 bindless 纹理表 + 帧 UBO + 实例表 + indirect 命令环；写 albedo /
//!   normal / matparam / emissive 四个颜色附件与 reverse-Z 深度并合批转只读，同时持有 ⑥ 合成写入的 HDR 中间目标与采样集。
//! - **关档策略**：主渲染链必经段（无开关）；空场（`indirect_count == 0`）跳过 draw，附件清空照常录制。
//! - **对外稳定契约**：保留 `gbuffer::gbuffer_targets::GBUFFER_SAMPLED_SET_DESC` 与
//!   `gbuffer::gbuffer_pipeline::GBUFFER_WRITE_PIPELINE` 路径，零冲击下游全部 pass。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与窄门面重出口 |
//! | `gbuffer_gpu.rs` | `GBufferStage` / `GBufferGpu` 运行时自治包（初始化 / resize / `sampler()` / `gbuffer_images()`） |
//! | `resources/gbuffer_targets.rs` | 四张 G-buffer 附件、HDR 中间目标与进程级静态采样器/描述符池复用 |
//! | `passes/gbuffer_pipeline.rs` | 不透明写入图形管线（复用 36B 4 属性顶点模板、reverse-Z、无背面剔除） |
//! | `passes/frame_draw.rs` | `GBufferFrameDraw`（① 进场五图屏障 + ④ 动态渲染/indirect draw + 出场转只读屏障） |

pub mod gbuffer_gpu;
pub mod passes;
pub mod resources;

// 兼容下游 pass 与 registry 的稳定契约路径。
pub(crate) use self::passes::gbuffer_pipeline;
pub(crate) use self::resources::gbuffer_targets;

pub use self::gbuffer_gpu::{GBufferGpu, GBufferStage};
pub use self::passes::GBufferFrameDraw;

use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayoutDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[&gbuffer_pipeline::GBUFFER_WRITE_PIPELINE];
pub(crate) const SET_LAYOUTS: &[&SetLayoutDesc] = &[&gbuffer_targets::GBUFFER_SAMPLED_SET_DESC];
