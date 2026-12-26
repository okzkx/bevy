//! GPU 视锥剔除 compute 管线与录制输入（主视图单集 `INSTANCE_SET_DESC` + 112B push）。

use std::collections::HashSet;

use ash::vk;
use bevy::math::Vec4;

use ash_common::bytes::{put_f32s, put_u32};
use ash_render_core::error::Result;
use ash_render_core::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use ash_render_core::core::binding::set_layout::{DescSet, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};
use ash_render_core::resident::tables::instance_table::INSTANCE_SET_DESC;

pub static CULL_PIPELINE: PipelineDesc = PipelineDesc {
    label: "cull",
    shader: "cull",
    entries: &[c"cs_main"],
    sets: &[&INSTANCE_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: CULL_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// compute push 总长（layout 声明 + WGSL `PushCull` 同源）：
/// 6×vec4 平面（96B）+ bound（u32 @96）+ 主视图剔除启用位（u32 @100，0 = 关）+ 8B 垫 = 112B。
const CULL_PUSH_SIZE: u32 = 112;

/// [`pack_cull_push`] 的 WGSL 布局镜像（与 `cull.wgsl::PushCull` 对照）。
#[repr(C)]
struct CullPushLayout {
    planes: [[f32; 4]; 6],
    bound: u32,
    main_cull: u32,
    _pad: [u32; 2],
}

const _: () = {
    assert!(std::mem::offset_of!(CullPushLayout, bound) == 96);
    assert!(std::mem::offset_of!(CullPushLayout, main_cull) == 100);
    assert!(std::mem::size_of::<CullPushLayout>() as u32 == CULL_PUSH_SIZE);
};

#[must_use]
fn pack_cull_push(
    planes: &[Vec4; 6],
    bound: u32,
    main_cull: bool,
) -> [u8; CULL_PUSH_SIZE as usize] {
    let mut out = [0u8; CULL_PUSH_SIZE as usize];
    for (i, plane) in planes.iter().enumerate() {
        put_f32s(&mut out, i * 16, &plane.to_array());
    }
    put_u32(&mut out, 96, bound);
    put_u32(&mut out, 100, u32::from(main_cull));
    out
}

/// 一帧剔除 dispatch 的录制输入。
#[derive(Clone, Copy)]
pub struct CullDraw {
    pub pass: ComputeHandles,
    pub push: [u8; CULL_PUSH_SIZE as usize],
    /// dispatch 组数 = `bound` 向上取整到 workgroup（64）。
    pub groups: u32,
}

/// 主视图视锥剔除 compute 管线（`INSTANCE_SET_DESC` 单集 + 112B push）。
pub struct CullPass {
    pipeline: ComputePipeline,
}

impl CullPass {
    /// 创建视锥剔除 compute 管线。
    ///
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        Ok(Self {
            pipeline: ComputePipeline::new(ctx, &CULL_PIPELINE, layouts, shaders)?,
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
        self.pipeline
            .reload_if_affected(ctx, &CULL_PIPELINE, layouts, shaders, dirty, rebuilt)
    }

    #[must_use]
    pub fn draw(&self, planes: &[Vec4; 6], bound: u32, main_cull: bool) -> CullDraw {
        CullDraw {
            pass: self.pipeline.handles(),
            push: pack_cull_push(planes, bound, main_cull),
            groups: bound.div_ceil(64),
        }
    }
}

impl CullDraw {
    /// 录制一帧视锥剔除 dispatch：写 `marks`（b3）与清 `gap_marks`（b9），下游仅 compute
    /// 阶段消费（遮挡回写 b3、indirect 读 b3/写 b9、透明收集读 b3），屏障精准收窄为
    /// `ComputeReadWrite`（不含冗余 `VERTEX_SHADER`）。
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
                Handoff::ComputeReadWrite,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::math::Vec4;

    use super::{pack_cull_push, CULL_PUSH_SIZE};

    #[test]
    fn pack_cull_push_layout() {
        let planes = [
            Vec4::new(1.0, 0.0, 0.0, 1.0),
            Vec4::new(-1.0, 0.0, 0.0, 1.0),
            Vec4::new(0.0, 1.0, 0.0, 1.0),
            Vec4::new(0.0, -1.0, 0.0, 1.0),
            Vec4::new(0.0, 0.0, 1.0, 0.0),
            Vec4::new(0.0, 0.0, -1.0, 1.0),
        ];
        let bytes = pack_cull_push(&planes, 77, true);
        assert_eq!(bytes.len(), CULL_PUSH_SIZE as usize);
        let read_f32 = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().expect("4B"));
        assert_eq!(read_f32(0), 1.0);
        assert_eq!(read_f32(92), 1.0);
        let bound = u32::from_le_bytes(bytes[96..100].try_into().expect("4B"));
        assert_eq!(bound, 77);
        let main_cull = u32::from_le_bytes(bytes[100..104].try_into().expect("4B"));
        assert_eq!(main_cull, 1);
        assert_eq!(pack_cull_push(&planes, 77, false)[100..104], [0u8; 4]);
        assert!(bytes[104..].iter().all(|&b| b == 0));
    }
}
