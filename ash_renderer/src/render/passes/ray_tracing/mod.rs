//! 光线求交描述符集与调试图：独立 compute 的求交调试视图。调试图不接任何绘制 pass
//! ——含 `RayQueryKHR` 的 shader 在非 光线求交设备上建不了管线，塞进后链会破坏"光线求交关时
//! 画面与基线逐位一致"的降级路径。
//!
//! 本模块持有：
//! - [`RayTracingTargets`]：按帧槽各一张 RGBA16F 调试图 + 统计缓冲（原子计数）+ 光线求交描述符集；
//!   随 swapchain 尺寸重建，TLAS/网格池句柄变化时重写描述符（`ensure_bindings`）。
//! - [`RayTracingPipelines`]：`tlas_build`（实例数组组装）与 `ray_debug`（主射线）两条 compute 管线。
//! - [`RayTracingFrameDraw`]：② 段录制束（BLAS 待建命令 + TLAS 构建 + 调试图 dispatch）。
//!
//! 光线求交描述符集布局：b0 TLAS / b1 顶点池 storage / b2 索引池 storage / b3 调试图 /
//! b4 统计（u32×2：射线数、命中数）。
//!
//! | 文件 | 内容 |
//! |---|---|
//! | `mod.rs` | 模块出口与重新导出 |
//! | `ray_tracing_pipelines.rs` | 描述符集、两条 compute 管线与 push 尺寸 |
//! | `ray_tracing_targets.rs` | 调试图、统计缓冲与描述符集（resize 级） |
//! | `ray_tracing_frame_draw.rs` | ② 段录制束与两个 dispatch 组装函数 |
//! | `ray_tracing_readback.rs` | 调试图回读（BRP `ray_tracing_dump`） |

mod ray_tracing_frame_draw;
mod ray_tracing_gpu;
mod ray_tracing_pipelines;
mod ray_tracing_port;
mod ray_tracing_readback;
mod ray_tracing_targets;

pub use self::ray_tracing_frame_draw::{ray_debug_draw, tlas_build_draw, RayTracingFrameDraw};
pub use self::ray_tracing_gpu::{RayTracingGpu, RayTracingStage};
pub(crate) use self::ray_tracing_pipelines::{
    RAY_DEBUG_PIPELINE, RAY_TRACING_SET_DESC, TLAS_BUILD_PIPELINE,
};
pub use self::ray_tracing_port::{
    apply_ray_tracing_settings, read_ray_tracing_census, read_ray_tracing_dump,
    read_ray_tracing_stats, RayTracingCensusParams, RayTracingDumpParams, RayTracingSetParams,
};
pub use self::ray_tracing_readback::readback_debug_image;

#[cfg(test)]
mod tests {
    use super::tlas_build_draw;
    use crate::render::core::record::compute::ComputeHandles;
    use ash::vk;

    fn dummy_pass() -> ComputeHandles {
        ComputeHandles {
            pipeline: vk::Pipeline::null(),
            layout: vk::PipelineLayout::null(),
            sets: &[],
        }
    }

    /// 空场景（0 实例）不产生 TLAS 组装 dispatch；非空按 64 线程/组向上取整。
    #[test]
    fn tlas_build_skips_empty_scene() {
        assert!(tlas_build_draw(dummy_pass(), 0, 0).is_none());
        let one = tlas_build_draw(dummy_pass(), 1, 0x1000).expect("1 实例必须录 dispatch");
        assert_eq!(one.groups, 1);
        assert_eq!(one.instance_count, 1);
        let sixty_five = tlas_build_draw(dummy_pass(), 65, 0).expect("65 实例必须录 dispatch");
        assert_eq!(sixty_five.groups, 2, "65 线程 = 2 组（64 线程/组）");
    }
}
