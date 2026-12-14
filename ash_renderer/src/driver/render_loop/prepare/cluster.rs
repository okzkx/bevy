//! 光源分簇的帧侧单元：取用束（`ClusterInput`）与帧槽 UBO / 光源脏行写入。

use ash::vk;
use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::error_syntax::ResultTierExt,
    render::{pack_cluster_uniforms, ClusterBuildDraw, LightingGpu, Prepared},
};

use crate::driver::view::FrameView;

/// 光源分簇与延迟光照合成取用束（自治 `LightingGpu` 单资源）。
#[derive(SystemParam)]
pub(in crate::driver) struct ClusterInput<'w> {
    pub(in crate::driver) gpu: ResMut<'w, LightingGpu>,
}

impl ClusterInput<'_> {
    /// 写本帧槽的 cluster 均匀数据和光源常驻表脏行。调用时该槽 fence 已等过。
    pub(in crate::driver) fn write_slot(
        &mut self,
        slot: usize,
        view: &FrameView,
        extent: vk::Extent2D,
    ) -> Result<(), BevyError> {
        let clusters = self.gpu.clusters_mut();
        let cluster_uniform = pack_cluster_uniforms(
            &view.view_proj,
            &view.inv_view_proj,
            extent,
            clusters.grid(),
            clusters.light_count(),
        );
        clusters
            .uniform(slot)
            .write(0, &cluster_uniform)
            .or_fatal("cluster 均匀数据写失败，渲染链无法继续")?;
        // 只写脏行；一行要在两个帧槽都写过才算清
        clusters
            .write_light_dirty(slot)
            .or_fatal("光源常驻表脏行写失败，渲染链无法继续")
    }
}

/// cluster_build 录制输入与自报追踪。
pub(in crate::driver) fn create_cluster_build_draw(
    cluster: &ClusterInput,
    count: u32,
) -> Prepared<ClusterBuildDraw> {
    cluster.gpu.prepare_cluster_build(count)
}
