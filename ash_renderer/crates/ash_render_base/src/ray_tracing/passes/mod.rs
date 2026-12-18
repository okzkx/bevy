//! 光线求交执行层：② 段录制束（BLAS 构建 + TLAS 组装/构建 + 可选调试图主射线）。

pub mod frame_draw;

pub use self::frame_draw::{ray_debug_draw, tlas_build_draw, RayTracingFrameDraw};
