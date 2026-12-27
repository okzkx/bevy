//! SSAO 目标族：每帧槽半/全分辨率 AO 图 + 关档 1×1 白 dummy + 描述符集。
//!
//! 复用 [`ColorTarget::new_storage_sampled`] 与 [`init_images_from_undefined`]，
//! 全部句柄由 RAII 子结构管理，零手写 `Drop`、零半建泄漏。

use ash::vk;

use ash_render_core::error::Result;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::owned_set_group::OwnedSetGroup;
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::one_shot_image::{init_images_from_undefined, ImageInitOp};
use ash_render_core::core::target::color::ColorTarget;

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// AO 图格式：单通道 32 位浮点，可 storage 写、sampled 读与回读。
const SSAO_FORMAT: vk::Format = vk::Format::R32_SFLOAT;

/// SSAO compute 写目标集：b0 = 原始半分辨率 AO，b1 = 全分辨率 AO，b2 = 双边去噪后半分辨率 AO（同帧槽）。
pub(crate) static SSAO_STORAGE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ssao_storage",
    &[
        BindingDesc::new(0, DescKind::StorageImage, COMPUTE),
        BindingDesc::new(1, DescKind::StorageImage, COMPUTE),
        BindingDesc::new(2, DescKind::StorageImage, COMPUTE),
    ],
);

/// 合成 pass 采样集真源收在底座 `shared_layouts`。
pub(crate) use ash_render_core::core::binding::shared_layouts::SSAO_SAMPLE_SET_DESC;

/// 半分辨率尺寸 = 全分辨率向上取整除以 2（下限 1）。
pub(crate) fn half_extent(extent: vk::Extent2D) -> vk::Extent2D {
    let full = nonzero_extent(extent);
    vk::Extent2D {
        width: full.width.div_ceil(2),
        height: full.height.div_ceil(2),
    }
}

/// 每帧槽半/全分辨率 AO 目标 + 1×1 白 dummy（字段声明序即析构序：池/布局先于图像）。
pub(crate) struct SsaoTargets {
    storage_group: OwnedSetGroup,
    sample_group: OwnedSetGroup,
    half_size: vk::Extent2D,
    full_size: vk::Extent2D,
    half: Vec<ColorTarget>,
    half_denoised: Vec<ColorTarget>,
    full: Vec<ColorTarget>,
    #[expect(dead_code, reason = "RAII 持有即保活：1×1 白 dummy 供关档采样集长期引用")]
    dummy: ColorTarget,
    written_slot: Option<usize>,
    /// 已完成有效 AO 写入的帧槽位图（第 `slot` 位为 1 表示该槽可直接回读）。
    valid_mask: u32,
}

impl SsaoTargets {
    /// 建布局、描述符池与 1×1 白 dummy；半/全分辨率 AO 图在首次 [`Self::ensure`] 时建。
    ///
    /// # Errors
    /// 布局/池/集/dummy 创建或一次性清白提交失败。
    pub(crate) fn new(ctx: &Context) -> Result<Self> {
        let device = &ctx.device;
        // 前 MAX_FRAMES_IN_FLIGHT 个是常规 storage_set，后 MAX_FRAMES_IN_FLIGHT 个是全分辨率诊断集
        let storage_group = OwnedSetGroup::new(
            device,
            &SSAO_STORAGE_SET_DESC,
            (MAX_FRAMES_IN_FLIGHT * 2) as u32,
        )?;
        // 前 MAX_FRAMES_IN_FLIGHT 个是按槽采样集，末位是关档 1×1 白 dummy 采样集
        let sample_group = OwnedSetGroup::new(
            device,
            &SSAO_SAMPLE_SET_DESC,
            (MAX_FRAMES_IN_FLIGHT + 1) as u32,
        )?;
        let dummy = ColorTarget::new_storage_sampled(
            ctx,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            SSAO_FORMAT,
            "SSAO 1×1 白 dummy",
        )?;
        let mut writer = DescriptorWriter::new(
            &SSAO_SAMPLE_SET_DESC,
            sample_group.raw_set(MAX_FRAMES_IN_FLIGHT),
        );
        writer.image(0, dummy.view(), vk::ImageLayout::GENERAL);
        writer.submit(device)?;
        init_images_from_undefined(
            ctx,
            &[
                ImageInitOp::color(dummy.image(), vk::ImageLayout::GENERAL)
                    .with_clear([1.0, 1.0, 1.0, 1.0]),
            ],
        )?;
        Ok(Self {
            storage_group,
            sample_group,
            half_size: vk::Extent2D::default(),
            full_size: vk::Extent2D::default(),
            half: Vec::new(),
            half_denoised: Vec::new(),
            full: Vec::new(),
            dummy,
            written_slot: None,
            valid_mask: 0,
        })
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下重建全部 AO 图并重写描述符集；同尺寸跳过。
    pub(crate) fn ensure_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let full_size = nonzero_extent(extent);
        if self.full_size == full_size
            && self.half.len() == MAX_FRAMES_IN_FLIGHT
            && self.full.len() == MAX_FRAMES_IN_FLIGHT
        {
            return Ok(());
        }
        self.rebuild_targets_inner(ctx, full_size)
    }

    /// 尺寸变化时重建全部 AO 图并重写描述符集；同尺寸空操作。
    ///
    /// # Errors
    /// 图创建、布局迁移或描述符写失败；失败时清空旧图与缓存尺寸以便干净重试。
    pub(crate) fn ensure(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let full_size = nonzero_extent(extent);
        if self.full_size == full_size
            && self.half.len() == MAX_FRAMES_IN_FLIGHT
            && self.full.len() == MAX_FRAMES_IN_FLIGHT
        {
            return Ok(());
        }
        unsafe { ctx.device.device_wait_idle() }?;
        self.rebuild_targets_inner(ctx, full_size)
    }

    fn rebuild_targets_inner(&mut self, ctx: &Context, full_size: vk::Extent2D) -> Result<()> {
        let device = &ctx.device;
        self.half.clear();
        self.half_denoised.clear();
        self.full.clear();
        self.half_size = vk::Extent2D::default();
        self.full_size = vk::Extent2D::default();
        self.written_slot = None;
        self.valid_mask = 0;

        let half_size = half_extent(full_size);
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            self.half.push(ColorTarget::new_storage_sampled(
                ctx,
                half_size,
                SSAO_FORMAT,
                "SSAO 半分辨率 AO",
            )?);
            self.half_denoised.push(ColorTarget::new_storage_sampled(
                ctx,
                half_size,
                SSAO_FORMAT,
                "SSAO 半分辨率去噪 AO",
            )?);
            self.full.push(ColorTarget::new_storage_sampled(
                ctx,
                full_size,
                SSAO_FORMAT,
                "SSAO 全分辨率 AO",
            )?);
        }

        let mut ops = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT * 3);
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            ops.push(ImageInitOp::color(
                self.half[slot].image(),
                vk::ImageLayout::GENERAL,
            ));
            ops.push(ImageInitOp::color(
                self.half_denoised[slot].image(),
                vk::ImageLayout::GENERAL,
            ));
            ops.push(ImageInitOp::color(
                self.full[slot].image(),
                vk::ImageLayout::GENERAL,
            ));
        }
        init_images_from_undefined(ctx, &ops)?;

        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let mut writer =
                DescriptorWriter::new(&SSAO_STORAGE_SET_DESC, self.storage_group.raw_set(slot));
            writer
                .image(0, self.half[slot].view(), vk::ImageLayout::GENERAL)
                .image(1, self.full[slot].view(), vk::ImageLayout::GENERAL)
                .image(2, self.half_denoised[slot].view(), vk::ImageLayout::GENERAL);
            writer.submit(device)?;

            let mut full_res = DescriptorWriter::new(
                &SSAO_STORAGE_SET_DESC,
                self.storage_group.raw_set(MAX_FRAMES_IN_FLIGHT + slot),
            );
            full_res
                .image(0, self.full[slot].view(), vk::ImageLayout::GENERAL)
                .image(1, self.full[slot].view(), vk::ImageLayout::GENERAL)
                .image(2, self.full[slot].view(), vk::ImageLayout::GENERAL);
            full_res.submit(device)?;

            let mut sample =
                DescriptorWriter::new(&SSAO_SAMPLE_SET_DESC, self.sample_group.raw_set(slot));
            sample.image(0, self.full[slot].view(), vk::ImageLayout::GENERAL);
            sample.submit(device)?;
        }

        self.half_size = half_size;
        self.full_size = full_size;
        Ok(())
    }

    #[must_use]
    pub(crate) fn layouts(&self) -> [SetLayout; 2] {
        [self.storage_group.layout(), self.sample_group.layout()]
    }

    #[must_use]
    pub(crate) fn storage_set(&self, slot: usize) -> DescSet {
        self.storage_group.set(slot)
    }

    #[must_use]
    pub(crate) fn full_res_storage_set(&self, slot: usize) -> DescSet {
        self.storage_group.set(MAX_FRAMES_IN_FLIGHT + slot)
    }

    #[must_use]
    pub(crate) fn sample_set(&self, slot: usize) -> DescSet {
        self.sample_group.set(slot)
    }

    #[must_use]
    pub(crate) fn dummy_sample_set(&self) -> DescSet {
        self.sample_group.set(MAX_FRAMES_IN_FLIGHT)
    }

    pub(crate) fn half_extent(&self) -> vk::Extent2D {
        self.half_size
    }

    pub(crate) fn full_extent(&self) -> vk::Extent2D {
        self.full_size
    }

    /// 安全按槽取全分辨率 AO 图（越界或未建时返回 `None`，绝不 panic）。
    #[must_use]
    pub(crate) fn full_image_checked(&self, slot: usize) -> Option<vk::Image> {
        self.full.get(slot).map(ColorTarget::image)
    }

    pub(crate) fn mark_written(&mut self, slot: usize) {
        if slot < MAX_FRAMES_IN_FLIGHT {
            self.written_slot = Some(slot);
            self.valid_mask |= 1u32 << slot;
        }
    }

    /// 本帧未执行 SSAO 时使该槽失效，避免统计接口回读过期画面。
    pub(crate) fn clear_slot(&mut self, slot: usize) {
        if slot >= MAX_FRAMES_IN_FLIGHT {
            return;
        }
        self.valid_mask &= !(1u32 << slot);
        if self.written_slot == Some(slot) {
            self.written_slot = (0..MAX_FRAMES_IN_FLIGHT).find(|&s| self.is_slot_valid(s));
        }
    }

    /// 场景卸载时清空全部槽位的写入新鲜度标记。
    pub(crate) fn reset_written(&mut self) {
        self.written_slot = None;
        self.valid_mask = 0;
    }

    /// 指定帧槽是否已完成有效 AO 写入。
    #[must_use]
    pub(crate) fn is_slot_valid(&self, slot: usize) -> bool {
        slot < MAX_FRAMES_IN_FLIGHT && (self.valid_mask & (1u32 << slot)) != 0
    }

    #[must_use]
    pub(crate) fn written_slot(&self) -> Option<usize> {
        self.written_slot
    }
}

fn nonzero_extent(extent: vk::Extent2D) -> vk::Extent2D {
    vk::Extent2D {
        width: extent.width.max(1),
        height: extent.height.max(1),
    }
}
