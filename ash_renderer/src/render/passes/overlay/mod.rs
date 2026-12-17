//! 调试 UI（egui）绘制：overlay 图形管线、字体/用户图集 GPU 账与动态顶点/索引环。
//!
//! - **三层归属**：末段调试工具壳（承载 Egui 调试窗口与 2D 叠加层）。
//! - **帧阶段位置**：⑩ 调试叠层与界面末尾（neighborhood、选中描边与 3D 调试线框之后、⑪ 出场提交之前，直接叠画到当前 swapchain）。
//! - **输入 / 输出**：读 bindless 纹理表（字体/用户图集槽）+ 每帧 UI 顶点/索引环；叠加输出到 swapchain 颜色附件。
//! - **关档策略**：本帧无 egui 镶嵌图元（`ui == None`）时整段跳过，零 draw 零屏障。
//!
//! | 目录 / 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与窄门面重出口 |
//! | `overlay_gpu.rs` | `OverlayGpu` 唯一自治 GPU 资源（合并管线、顶点环与图集账面，对外零 `ash::vk`） |
//! | `resources/` | `AtlasGpu`（统一 RGBA8 整传与 graveyard 回收）与 `UiVertexRing`（20B 顶点/索引映射环） |
//! | `passes/` | `OverlayPipeline`（无深度 `VUID-08913` 图形管线）与 `UiDraw` / `UiPaint` / `UiDrawCall` |

pub mod overlay_gpu;
pub(crate) mod passes;
pub(crate) mod resources;

pub use self::overlay_gpu::OverlayGpu;
pub use self::passes::{UiDraw, UiDrawCall, UiPaint};
pub(crate) use self::passes::OVERLAY_PIPELINE;
pub(crate) use self::resources::UiVertex;

use crate::render::core::binding::pipeline_layout::PipelineDesc;

pub(crate) const PIPELINES: &[&PipelineDesc] = &[&OVERLAY_PIPELINE];
