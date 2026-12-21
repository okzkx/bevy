//! BRP 渲染功能读数与开关方法族：一文件对应一个渲染功能，固定套路 =
//! census 对照（GPU 标记 vs CPU 参照）+ set 开关（egui checkbox 同源）。
//! 边界统一：只读标记/只写开关，读数不回灌绘制决策。

pub(crate) mod cluster;
pub(crate) mod color_scope;
pub(crate) mod cull;
pub(crate) mod draw_stats;
pub(crate) mod gap;
pub(crate) mod gi;
pub(crate) mod grading;
pub(crate) mod ibl;
pub(crate) mod light_gizmo;
pub(crate) mod lod;
pub(crate) mod ray_tracing;
pub(crate) mod render_settings;
pub(crate) mod render_settings_snapshot;
pub(crate) mod residency;
pub(crate) mod shadow;
pub(crate) mod sky;
pub(crate) mod ssao;
pub(crate) mod ssr;
pub(crate) mod streaming;
