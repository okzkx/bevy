//! 每个渲染功能的宿主侧备料：读 ECS/scene → 写 UBO/环 → 组装录制束，喂给
//! `render_loop` 的 `draw_frame`。GPU 实现本体在 `crate::render::passes`，与本目录同名。

mod cluster;
mod debug_draw;
mod gi;
mod ibl;
mod overlay;
mod post;
mod ray_tracing;
mod reflection;
mod shadow;
mod ssao;
mod transparent;
mod visibility;

pub(in crate::driver) use self::cluster::{create_cluster_build_draw, ClusterInput};
pub(in crate::driver) use self::debug_draw::{
    prepare_debug_draw, DebugDrawFrameArgs, DebugDrawInput, EmissiveGizmoCache,
};
pub(in crate::driver) use self::gi::{GiFrameArgs, GiInput};
pub(in crate::driver) use self::ibl::IblInput;
pub(in crate::driver) use self::overlay::{create_overlay_draw, OverlayInput, UiDrawOutput};
pub(in crate::driver) use self::post::PostInput;
pub(in crate::driver) use self::ray_tracing::{prepare_ray_tracing, RayTracingFrameArgs};
pub(in crate::driver) use self::reflection::{ReflectionFrameArgs, ReflectionInput};
pub(in crate::driver) use self::shadow::{
    shadow_frame_draw, ShadowDrawArgs, ShadowInput, ShadowPlan, ShadowUboArgs,
};
pub(in crate::driver) use self::ssao::SsaoInput;
pub(in crate::driver) use self::transparent::{transparent_draw, TransparentInput};
pub(in crate::driver) use self::visibility::{prepare_visibility, VisibilityInput};
