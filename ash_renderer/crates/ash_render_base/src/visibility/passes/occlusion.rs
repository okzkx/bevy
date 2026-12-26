//! Hi-Z 遮挡测试 compute 管线与录制输入（`[instance_set, hiz_occlusion]` 双集 + 80B push）。

use std::collections::HashSet;

use ash::vk;
use bevy::math::Mat4;

use ash_common::bytes::{put_f32s, put_mat4, put_u32};
use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use ash_render_core::core::binding::set_layout::{DescSet, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};
use ash_render_core::resident::tables::instance_table::INSTANCE_SET_DESC;

use super::super::resources::HIZ_OCCLUSION_SET_DESC;

pub(crate) static OCCLUSION_PIPELINE: PipelineDesc = PipelineDesc {
    label: "occlusion",
    shader: "occlusion",
    entries: &[c"cs_main"],
    sets: &[&INSTANCE_SET_DESC, &HIZ_OCCLUSION_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: OCCLUSION_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// compute push 总长（layout 声明 + WGSL `PushOcclusion` 同源）：
/// mat4（64B）+ screen（8B @64）+ bound（u32 @72）+ 4B 垫 = 80B。
const OCCLUSION_PUSH_SIZE: u32 = 80;

/// [`pack_occlusion_push`] 的 WGSL 布局镜像（与 `occlusion.wgsl::PushOcclusion` 对照）。
#[repr(C)]
struct OcclusionPushLayout {
    view_proj: [[f32; 4]; 4],
    screen: [f32; 2],
    bound: u32,
    _pad: u32,
}

const _: () = {
    assert!(std::mem::offset_of!(OcclusionPushLayout, screen) == 64);
    assert!(std::mem::offset_of!(OcclusionPushLayout, bound) == 72);
    assert!(std::mem::size_of::<OcclusionPushLayout>() as u32 == OCCLUSION_PUSH_SIZE);
};

#[must_use]
fn pack_occlusion_push(
    view_proj: &Mat4,
    screen: [f32; 2],
    bound: u32,
) -> [u8; OCCLUSION_PUSH_SIZE as usize] {
    let mut out = [0u8; OCCLUSION_PUSH_SIZE as usize];
    put_mat4(&mut out, 0, view_proj);
    put_f32s(&mut out, 64, &screen);
    put_u32(&mut out, 72, bound);
    out
}

/// 一帧遮挡 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct OcclusionDraw {
    pub pass: ComputeHandles,
    pub push: [u8; OCCLUSION_PUSH_SIZE as usize],
    /// dispatch 组数 = `bound` 向上取整到 workgroup（64）。
    pub groups: u32,
    /// 本帧槽的 Hi-Z 全链采样描述符。
    pub hiz_set: DescSet,
}

/// 遮挡 compute 管线（`[instance_set, hiz]` 双集 + 80B push）。
pub struct OcclusionPass {
    pipeline: ComputePipeline,
}

impl OcclusionPass {
    /// 创建遮挡 compute 管线。
    ///
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            pipeline: ComputePipeline::new(ctx, &OCCLUSION_PIPELINE, layouts, shaders)?,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.pipeline.reload_if_affected(
            ctx,
            &OCCLUSION_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )
    }

    #[must_use]
    pub fn draw(
        &self,
        view_proj: &Mat4,
        screen: [f32; 2],
        bound: u32,
        hiz_set: DescSet,
    ) -> OcclusionDraw {
        OcclusionDraw {
            pass: self.pipeline.handles(),
            push: pack_occlusion_push(view_proj, screen, bound),
            groups: bound.div_ceil(64),
            hiz_set,
        }
    }
}

impl OcclusionDraw {
    /// 录制一帧遮挡 dispatch：合并写 `marks`（b3）与 `occ`（b6），下游仅 compute 消费
    /// （`build_indirect` / `transparent_collect`），屏障收窄为 `ComputeRead`。
    pub(crate) fn record(
        &self,
        device: &ash::Device,
        command_buffer: vk::CommandBuffer,
        instance_set: DescSet,
    ) {
        unsafe {
            self.pass.record(
                device,
                command_buffer,
                &[instance_set, self.hiz_set],
                &self.push,
                self.groups,
                Handoff::ComputeRead,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::math::{Mat4, Vec3};

    use super::{pack_occlusion_push, OCCLUSION_PUSH_SIZE};

    #[test]
    fn pack_occlusion_push_layout() {
        let vp = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        let bytes = pack_occlusion_push(&vp, [1280.0, 720.0], 77);
        assert_eq!(bytes.len(), OCCLUSION_PUSH_SIZE as usize);
        let read_f32 = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().expect("4B"));
        assert_eq!(read_f32(0), 1.0);
        assert_eq!(read_f32(56), 3.0);
        assert_eq!(read_f32(60), 1.0);
        assert_eq!(read_f32(64), 1280.0);
        assert_eq!(read_f32(68), 720.0);
        let bound = u32::from_le_bytes(bytes[72..76].try_into().expect("4B"));
        assert_eq!(bound, 77);
        assert!(bytes[76..].iter().all(|&b| b == 0));
    }
}
