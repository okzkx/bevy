//! 调试 UI（egui）绘制：overlay 图形管线、字体图集 GPU 账、每帧 UI 顶点/索引环。
//!
//! - **九段位置**：⑧ 末尾（后处理 SMAA 写完 swapchain 之后、⑨ 提交之前，直接叠画到当前呈现目标）。
//! - **输入 / 输出**：读 bindless 纹理表（字体图集槽）+ 每帧 UI 顶点/索引环；叠加输出到 swapchain 颜色附件。
//! - **关档策略**：本帧无 egui 镶嵌图元（`ui == None`）时整段跳过，零 draw 零屏障。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与子模块声明 |
//! | `atlas_gpu.rs` | 字体图集 GPU 纹理生命周期与旧图集延迟回收 |
//! | `overlay_pipeline.rs` | egui 2D alpha 混合图形管线与录制束 |
//! | `ui_vertex_ring.rs` | 按在飞帧槽轮转的 UI 顶点/索引映射环 |

pub(crate) mod atlas_gpu;
pub(crate) mod overlay_pipeline;
pub(crate) mod ui_vertex_ring;
