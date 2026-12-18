//! 显示域校色 UBO 环与 tonemap set4 描述符集资源族。

use ash::vk;

use ash_render_core::error::Result;
use ash_render_core::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::buffer::{BufferRole, FrameRings};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};

use super::super::config::COLOR_GRADING_PARAMS_SIZE;

const FRAGMENT: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// tonemap 的 set4：只带校色参数 UBO。
pub(crate) static COLOR_GRADING_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "color_grading",
    &[BindingDesc::new(
        0,
        DescKind::UniformBuffer,
        stages(&[FRAGMENT]),
    )],
);

/// 校色资源族：参数 UBO ×帧槽 + 描述符集 ×帧槽（由 `PostGpu` 独占）。
pub(crate) struct ColorGradingTargets {
    device: ash::Device,
    params: FrameRings,
    sets: Vec<vk::DescriptorSet>,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
}

impl ColorGradingTargets {
    /// 建 UBO 环与 set（复用统一描述符池分配助手，构造内写满）。
    ///
    /// # Errors
    /// 描述符布局/池/集或 buffer 创建失败。
    pub(crate) fn new(ctx: &Context) -> Result<Self> {
        let slots = MAX_FRAMES_IN_FLIGHT;
        let params = FrameRings::new(
            &ctx.device,
            ctx.memory_contract(),
            u64::from(COLOR_GRADING_PARAMS_SIZE),
            BufferRole::FrameUniform,
        )?;
        let layout = COLOR_GRADING_SET_DESC.create(&ctx.device)?;
        let (pool, sets) = match unsafe {
            allocate_descriptor_sets_with_pool(
                &ctx.device,
                &[(&COLOR_GRADING_SET_DESC, layout, slots as u32)],
            )
        } {
            Ok(pair) => pair,
            Err(err) => {
                unsafe { ctx.device.destroy_descriptor_set_layout(layout, None) };
                return Err(err);
            }
        };
        let this = Self {
            device: ctx.device.clone(),
            params,
            sets,
            layout,
            pool,
        };
        for slot in 0..slots {
            let mut writer = DescriptorWriter::new(&COLOR_GRADING_SET_DESC, this.sets[slot]);
            writer.buffer(0, this.params.raw(slot), 0, vk::WHOLE_SIZE);
            writer.submit(&ctx.device)?;
        }
        Ok(this)
    }

    pub(crate) fn write(
        &mut self,
        slot: usize,
        bytes: &[u8; COLOR_GRADING_PARAMS_SIZE as usize],
    ) -> Result<()> {
        self.params.slot_mut(slot).write(0, bytes)
    }

    #[must_use]
    pub(crate) fn set(&self, slot: usize) -> DescSet {
        DescSet::new(&COLOR_GRADING_SET_DESC, self.sets[slot % self.sets.len()])
    }

    #[must_use]
    pub(crate) fn layout(&self) -> SetLayout {
        SetLayout::new(&COLOR_GRADING_SET_DESC, self.layout)
    }
}

impl Drop for ColorGradingTargets {
    fn drop(&mut self) {
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.layout != vk::DescriptorSetLayout::null() {
                self.device.destroy_descriptor_set_layout(self.layout, None);
            }
        }
    }
}

impl std::fmt::Debug for ColorGradingTargets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColorGradingTargets")
            .field("slots", &self.sets.len())
            .finish_non_exhaustive()
    }
}
