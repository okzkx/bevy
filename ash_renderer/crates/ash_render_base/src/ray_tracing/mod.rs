//! 光线求交（RayQuery）：四层自治包（配置 → 资源 → 执行 → 控制面）。
//!
//! - **三层归属**：层 1 · 基础层可选设施（BLAS/TLAS 与 `RAY_SCENE_SET_DESC`）；主射线调试图与拾取服务于调试工具。
//! - **帧阶段位置**：② 前置计算（BLAS 待建命令 + TLAS 实例数组组装/构建 + 可选主射线调试图）；
//!   分辨率无关的 [`RAY_SCENE_SET_DESC`] 同时向 ⑤ 屏幕前光照的 GI 与 RT 屏幕阴影供数。
//! - **描述符集分离**：
//!   - [`RAY_SCENE_SET_DESC`]（b0 TLAS / b1 顶点池 / b2 索引池）：常驻且与窗口分辨率无关，
//!     连续 resize 期间零重建、零断链；
//!   - [`RAY_DEBUG_SET_DESC`]（b0 RGBA16F 调试图 / b1 8B 统计缓冲）：仅在 `debug = true` 时
//!     懒分配，关闭时等在飞帧排空后立即归还显存（默认零显存占用）。
//! - **关档策略**：设备不支持时 [`RayTracingGpu`] 缺席；`RayTracingSettings::enabled == false` 时
//!   整段跳过并释放调试显存，画面与无光线求交基线逐位一致。
//!
//! | 目录/文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片与门面重出口 |
//! | `ray_tracing_gpu.rs` | `RayTracingStage` / `RayTracingGpu` 运行时自治包（吸收跨帧 TLAS 状态机与 `prepare`） |
//! | `config/` | `RayTracingSettings` 与调试子视图范围校验 |
//! | `resources/` | `BlasRegistry`、`TlasFrame`、`RayScene`、`RaySceneSet`、懒分配 `RayDebugTargets` 与管线配方 |
//! | `passes/` | ② 段录制束（BLAS/TLAS 单道收口屏障 + 四集绑定调试图） |
//! | `port/` | 对外类型化控制面（`ray_tracing_set` / `stats` / `census` / `dump`） |

pub mod config;
mod frame_state;
pub mod passes;
pub mod port;
pub mod ray_tracing_gpu;
pub mod resources;

pub use self::config::RayTracingSettings;
pub use self::passes::RayTracingFrameDraw;
pub use self::ray_tracing_gpu::{
    RayTracingGpu, RayTracingPrepareInput, RayTracingPrepared, RayTracingStage, TlasDirtyHint,
};
pub use self::resources::RayScene;
pub(crate) use self::resources::{
    RAY_DEBUG_PIPELINE, RAY_DEBUG_SET_DESC, RAY_PICK_PIPELINE, RAY_PICK_SET_DESC,
    RAY_SCENE_SET_DESC, TLAS_BUILD_PIPELINE,
};

use ash_render_core::core::binding::pipeline_layout::PipelineDesc;
use ash_render_core::core::binding::set_layout::SetLayoutDesc;

pub const PIPELINES: &[&PipelineDesc] =
    &[&TLAS_BUILD_PIPELINE, &RAY_DEBUG_PIPELINE, &RAY_PICK_PIPELINE];
pub const SET_LAYOUTS: &[&SetLayoutDesc] = &[
    &RAY_SCENE_SET_DESC,
    &RAY_DEBUG_SET_DESC,
    &RAY_PICK_SET_DESC,
];

#[cfg(test)]
mod tests {
    use ash::vk;
    use bevy::math::{Vec2, Vec3};

    use super::passes::tlas_build_draw;
    use super::resources::TlasBuildMode;
    use ash_render_core::core::record::compute::ComputeHandles;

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

    /// 锁定命中属性重心权重与 Vulkan 规范一致（防止顶点权重循环错位）。
    #[test]
    fn ray_hit_attributes_use_vulkan_vertex_weights() {
        let source = include_str!("../../../../shaders/common/ray_tracing/raytracing.wgsl");
        for expression in [
            "g.position = p0 * w + p1 * bary.x + p2 * bary.y;",
            "g.normal = n0 * w + n1 * bary.x + n2 * bary.y;",
            "g.uv = uv0 * w + uv1 * bary.x + uv2 * bary.y;",
        ] {
            assert!(
                source.contains(expression),
                "shader contract changed: {expression}"
            );
        }
        let vertices = [
            Vec3::new(1.0, 2.0, 0.0),
            Vec3::new(9.0, 2.0, 0.0),
            Vec3::new(1.0, 8.0, 0.0),
        ];
        for (bary, expected) in [
            (Vec2::ZERO, vertices[0]),
            (Vec2::X, vertices[1]),
            (Vec2::Y, vertices[2]),
            (Vec2::new(0.2, 0.3), Vec3::new(2.6, 3.8, 0.0)),
        ] {
            let reconstructed =
                vertices[0] * (1.0 - bary.x - bary.y) + vertices[1] * bary.x + vertices[2] * bary.y;
            assert!((reconstructed - expected).length() < 1e-5);
        }
    }
}
