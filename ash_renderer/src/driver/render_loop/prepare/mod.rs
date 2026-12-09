//! 每个渲染功能的宿主侧备料：读 ECS/scene → 写 UBO/环 → 组装录制束，喂给
//! `render_loop` 的 `draw_frame`。GPU 实现本体在 `crate::render::passes`，与本目录同名。

mod cluster;
mod culling;
mod gi;
mod indirect;
mod lod;
mod overlay;
mod post;
mod ray_tracing;
mod reflection;
mod shadow;
mod ssao;
mod transparent;

pub(in crate::driver) use self::cluster::{create_cluster_build_draw, ClusterInput};
pub(in crate::driver) use self::culling::{
    create_frustum_cull_draw, create_occlusion_draw, FrustumCullInput, OcclusionGate,
    OcclusionInput,
};
pub(in crate::driver) use self::gi::{prepare_gi, EmissiveIncrement, GiFrameLocal, GiInput};
pub(in crate::driver) use self::indirect::{create_indirect_draw, IndirectInput};
pub(in crate::driver) use self::lod::{create_lod_draw, LodInput};
pub(in crate::driver) use self::overlay::{create_overlay_draw, OverlayInput};
pub(in crate::driver) use self::post::{
    bloom_draw, color_scope_draw, exposure_draw, smaa_draws, PostInput,
};
pub(in crate::driver) use self::ray_tracing::{prepare_ray_tracing, RayTracingFrameLocal};
pub(in crate::driver) use self::reflection::{prepare_reflection, ReflectionInput};
pub(in crate::driver) use self::shadow::{shadow_frame_draw, ShadowInput};
pub(in crate::driver) use self::ssao::{prepare_ssao, SsaoFrameLocal, SsaoInput};
pub(in crate::driver) use self::transparent::{transparent_draw, TransparentInput};
