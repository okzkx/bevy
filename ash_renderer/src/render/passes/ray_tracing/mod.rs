//! 光线求交（RayQuery）：BLAS/TLAS 构建、求交描述符集与独立调试视图。
//!
//! - **九段位置**：② 前置计算（BLAS 待建命令 + TLAS 实例数组组装 + 可选主射线调试图）；
//!   描述符集同时向 ④.5 GI `estimation` 供数。
//! - **输入 / 输出**：读实例表 + 网格顶点/索引池；维护 TLAS 与每槽 `RAY_TRACING_SET_DESC`（b0 TLAS /
//!   b1 顶点池 / b2 索引池 / b3 RGBA16F 调试图 / b4 原子统计）。
//! - **关档策略**：设备不支持时 `RayTracingGpu` 缺席；`RayTracingSettings::enabled == false` 或未就绪时
//!   整段跳过（`None`），画面与无光线求交基线逐位一致；`debug == false` 时仅构建 TLAS 不派发调试图。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `ray_tracing_gpu.rs` | `RayTracingStage` / `RayTracingGpu` 运行时自治包（收拢 `RayScene` + 目标 + 管线） |
//! | `ray_tracing_port.rs` | 对外窄控制面（设置校验 / `stats` / `census` / `dump`） |
//! | `ray_tracing_pipelines.rs` | 描述符集、`tlas_build` 与 `ray_debug` 两条 compute 管线 |
//! | `ray_tracing_targets.rs` | 调试图、统计缓冲与按帧槽描述符集（resize 级） |
//! | `ray_tracing_frame_draw.rs` | ② 段录制束与两个 dispatch 组装函数 |
//! | `ray_tracing_readback.rs` | 调试图回读助手 |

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
    use crate::render::ray_tracing::TlasBuildMode;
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
        assert!(tlas_build_draw(dummy_pass(), 0, 0, true, TlasBuildMode::Build).is_none());
        let one = tlas_build_draw(dummy_pass(), 1, 0x1000, true, TlasBuildMode::Build)
            .expect("1 实例必须录 dispatch");
        assert_eq!(one.groups, 1);
        assert_eq!(one.instance_count, 1);
        assert_eq!(one.mode, TlasBuildMode::Build);
        let sixty_five = tlas_build_draw(dummy_pass(), 65, 0, false, TlasBuildMode::Update)
            .expect("65 实例必须录 dispatch");
        assert_eq!(sixty_five.groups, 2, "65 线程 = 2 组（64 线程/组）");
        assert_eq!(sixty_five.mode, TlasBuildMode::Update);
    }
}
