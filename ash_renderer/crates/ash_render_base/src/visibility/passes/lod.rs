//! GPU LOD 选档 compute 管线与录制输入（`INSTANCE_SET_DESC` 单集 + 96B push）。

use std::collections::HashSet;

use ash::vk;
use bevy::math::Mat4;

use ash_common::bytes::{put_f32, put_f32s, put_mat4, put_u32};
use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use ash_render_core::core::binding::set_layout::{DescSet, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};
use ash_render_core::resident::tables::instance_table::INSTANCE_SET_DESC;

pub(crate) static LOD_SELECT_PIPELINE: PipelineDesc = PipelineDesc {
    label: "lod_select",
    shader: "lod_select",
    entries: &[c"cs_main"],
    sets: &[&INSTANCE_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: LOD_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// compute push 总长（layout 声明 + WGSL `PushLod` 同源）：
/// mat4（64B）+ screen（8B @64）+ bound（u32 @72）+ threshold（f32 @76）+ hysteresis（f32 @80）+ 12B 垫 = 96B。
const LOD_PUSH_SIZE: u32 = 96;

/// [`pack_lod_push`] 的 WGSL 布局镜像（与 `lod_select.wgsl::PushLod` 对照）。
#[repr(C)]
struct LodPushLayout {
    view_proj: [[f32; 4]; 4],
    screen: [f32; 2],
    bound: u32,
    threshold: f32,
    hysteresis: f32,
    _pad: [u32; 3],
}

const _: () = {
    assert!(std::mem::offset_of!(LodPushLayout, screen) == 64);
    assert!(std::mem::offset_of!(LodPushLayout, bound) == 72);
    assert!(std::mem::offset_of!(LodPushLayout, threshold) == 76);
    assert!(std::mem::offset_of!(LodPushLayout, hysteresis) == 80);
    assert!(std::mem::size_of::<LodPushLayout>() as u32 == LOD_PUSH_SIZE);
};

#[must_use]
fn pack_lod_push(
    view_proj: &Mat4,
    screen: [f32; 2],
    bound: u32,
    threshold_px: f32,
    hysteresis: f32,
) -> [u8; LOD_PUSH_SIZE as usize] {
    let mut out = [0u8; LOD_PUSH_SIZE as usize];
    put_mat4(&mut out, 0, view_proj);
    put_f32s(&mut out, 64, &screen);
    put_u32(&mut out, 72, bound);
    put_f32(&mut out, 76, threshold_px);
    put_f32(&mut out, 80, hysteresis);
    out
}

/// 一次选档 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct LodDraw {
    pub pass: ComputeHandles,
    pub push: [u8; LOD_PUSH_SIZE as usize],
    /// dispatch 组数 = `bound` 向上取整到 workgroup（64）。
    pub groups: u32,
}

/// 选档 compute 管线（`INSTANCE_SET_DESC` 单集 + 96B push）。
pub struct LodPass {
    pipeline: ComputePipeline,
}

impl LodPass {
    /// 创建 LOD 选档 compute 管线。
    ///
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            pipeline: ComputePipeline::new(ctx, &LOD_SELECT_PIPELINE, layouts, shaders)?,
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
            &LOD_SELECT_PIPELINE,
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
        threshold_px: f32,
        hysteresis: f32,
    ) -> LodDraw {
        LodDraw {
            pass: self.pipeline.handles(),
            push: pack_lod_push(view_proj, screen, bound, threshold_px, hysteresis),
            groups: bound.div_ceil(64),
        }
    }
}

impl LodDraw {
    /// 录制一帧选档 dispatch：写档位环 b8，下游仅 compute 消费（`build_indirect` / `shadow_build`），
    /// 屏障精准收窄为 `ComputeRead`。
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
                &[instance_set],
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

    use super::{pack_lod_push, LOD_PUSH_SIZE};

    #[test]
    fn pack_lod_push_layout() {
        let vp = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        let bytes = pack_lod_push(&vp, [1280.0, 720.0], 77, 256.0, 0.25);
        assert_eq!(bytes.len(), LOD_PUSH_SIZE as usize);
        let read_f32 = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().expect("4B"));
        assert_eq!(read_f32(0), 1.0);
        assert_eq!(read_f32(64), 1280.0);
        assert_eq!(read_f32(68), 720.0);
        let read_u32 = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().expect("4B"));
        assert_eq!(read_u32(72), 77);
        assert_eq!(read_f32(76), 256.0);
        assert_eq!(read_f32(80), 0.25);
        assert!(bytes[84..].iter().all(|&b| b == 0));
    }
}
