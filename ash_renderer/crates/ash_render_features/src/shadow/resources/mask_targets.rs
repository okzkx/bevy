//! 独立屏幕阴影遮罩目标族（`R8_UNORM`）：
//! - 每帧槽 2 张全分辨率 `R8_UNORM` 附件（`raw` 给 ScreenShadow 输出，`final` 给双边去噪中间结果）；
//! - 1 张 1×1 白 dummy（值 1.0，`SHADER_READ_ONLY_OPTIMAL`），供关档帧恒绑进合成 set7 保持恒等；
//! - 全部目标与描述符集均复用底座 `ColorTarget`、`OwnedSetGroup` 与 `init_images_from_undefined`，零手写 Drop。

use ash::vk;

use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::owned_set_group::OwnedSetGroup;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayout};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::one_shot_image::{init_images_from_undefined, ImageInitOp};
use ash_render_core::core::target::color::ColorTarget;
use ash_render_core::error::Result;

/// 屏幕阴影遮罩附件格式：8-bit 单通道归一化可见度（1600×900 仅 1.37 MiB/张）。
pub const SHADOW_MASK_FORMAT: vk::Format = vk::Format::R8_UNORM;

/// 屏幕阴影遮罩采样集真源收在底座 `shared_layouts`。
pub(crate) use ash_render_core::core::binding::shared_layouts::SHADOW_MASK_SET_DESC;

/// 全分辨率屏幕阴影遮罩目标族（字段声明序即析构序：描述符组先于目标图像释放）。
pub struct ShadowMaskTargets {
    set_group: OwnedSetGroup,
    extent: vk::Extent2D,
    raw: Vec<ColorTarget>,
    final_img: Vec<ColorTarget>,
    #[expect(dead_code, reason = "RAII 保活：1×1 白 dummy 供关档采样集长期引用")]
    dummy: ColorTarget,
}

impl ShadowMaskTargets {
    /// 建描述符组、1×1 恒白兜底图并按初始尺寸创建双缓冲遮罩附件。
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let device = &ctx.device;
        // 前 MAX_FRAMES_IN_FLIGHT 为 raw 集，次段为 final 集，末位为关档 1×1 白 dummy 集。
        let total_sets = (MAX_FRAMES_IN_FLIGHT * 2 + 1) as u32;
        let set_group = OwnedSetGroup::new(device, &SHADOW_MASK_SET_DESC, total_sets)?;
        let dummy = ColorTarget::new_sampled_clearable(
            ctx,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            SHADOW_MASK_FORMAT,
            "阴影遮罩 1×1 白 dummy",
        )?;
        let mut writer = DescriptorWriter::new(
            &SHADOW_MASK_SET_DESC,
            set_group.raw_set(MAX_FRAMES_IN_FLIGHT * 2),
        );
        writer.image(0, dummy.view(), vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        writer.submit(device)?;
        init_images_from_undefined(
            ctx,
            &[
                ImageInitOp::color(dummy.image(), vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .with_clear([1.0, 0.0, 0.0, 0.0]),
            ],
        )?;
        let mut this = Self {
            set_group,
            extent: vk::Extent2D::default(),
            raw: Vec::new(),
            final_img: Vec::new(),
            dummy,
        };
        this.ensure_idle(ctx, extent)?;
        Ok(this)
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下幂等重建 `raw` / `final` 附件。
    pub fn ensure_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let size = vk::Extent2D {
            width: extent.width.max(1),
            height: extent.height.max(1),
        };
        if self.extent == size && !self.raw.is_empty() {
            return Ok(());
        }
        self.rebuild_targets_inner(ctx, size)
    }

    /// 尺寸变化时幂等重建 `raw` / `final` 附件并重写对应描述符集。
    pub fn ensure(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let size = vk::Extent2D {
            width: extent.width.max(1),
            height: extent.height.max(1),
        };
        if self.extent == size && !self.raw.is_empty() {
            return Ok(());
        }
        if !self.raw.is_empty() {
            unsafe { ctx.device.device_wait_idle() }?;
        }
        self.rebuild_targets_inner(ctx, size)
    }

    fn rebuild_targets_inner(&mut self, ctx: &Context, size: vk::Extent2D) -> Result<()> {
        let device = &ctx.device;
        let mut raw_list = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
        let mut final_list = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let raw = ColorTarget::new(ctx, size, SHADOW_MASK_FORMAT, false, "shadow_mask_raw")?;
            let fin = ColorTarget::new(ctx, size, SHADOW_MASK_FORMAT, false, "shadow_mask_final")?;
            ctx.name_object(raw.image(), &format!("shadow_mask_raw_{slot}"));
            ctx.name_object(fin.image(), &format!("shadow_mask_final_{slot}"));
            raw_list.push(raw);
            final_list.push(fin);
        }
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let mut wr = DescriptorWriter::new(&SHADOW_MASK_SET_DESC, self.set_group.raw_set(slot));
            wr.image(
                0,
                raw_list[slot].view(),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            wr.submit(device)?;

            let mut wf = DescriptorWriter::new(
                &SHADOW_MASK_SET_DESC,
                self.set_group.raw_set(MAX_FRAMES_IN_FLIGHT + slot),
            );
            wf.image(
                0,
                final_list[slot].view(),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            wf.submit(device)?;
        }
        self.raw = raw_list;
        self.final_img = final_list;
        self.extent = size;
        Ok(())
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.set_group.layout()
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.extent
    }

    #[must_use]
    pub fn raw_image(&self, slot: usize) -> vk::Image {
        self.raw[slot].image()
    }

    #[must_use]
    pub fn raw_view(&self, slot: usize) -> vk::ImageView {
        self.raw[slot].view()
    }

    #[must_use]
    pub fn final_image(&self, slot: usize) -> vk::Image {
        self.final_img[slot].image()
    }

    #[must_use]
    pub fn final_view(&self, slot: usize) -> vk::ImageView {
        self.final_img[slot].view()
    }

    #[must_use]
    pub fn raw_set(&self, slot: usize) -> DescSet {
        self.set_group.set(slot)
    }

    #[must_use]
    pub fn final_set(&self, slot: usize) -> DescSet {
        self.set_group.set(MAX_FRAMES_IN_FLIGHT + slot)
    }

    #[must_use]
    pub fn dummy_set(&self) -> DescSet {
        self.set_group.set(MAX_FRAMES_IN_FLIGHT * 2)
    }
}
