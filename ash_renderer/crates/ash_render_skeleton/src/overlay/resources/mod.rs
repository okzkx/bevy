//! overlay GPU 资源层：字体/用户贴图生命周期（`AtlasGpu`）与动态顶点/索引环（`UiVertexRing`）。

pub(crate) mod atlas_gpu;
pub(crate) mod ui_vertex_ring;

pub(crate) use self::atlas_gpu::AtlasGpu;
pub(crate) use self::ui_vertex_ring::UiVertexRing;
pub use self::ui_vertex_ring::UiVertex;
