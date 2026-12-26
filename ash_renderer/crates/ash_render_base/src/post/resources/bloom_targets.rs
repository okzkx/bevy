//! Bloom 降/升采样链 GPU 目标、自有线性采样器与帧槽参数 UBO 环。

use ash::{vk, Device};
use bevy::log::{debug, info};

use ash_render_core::error::Result;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{
    merged_pool_sizes, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::buffer::{BufferHandle, BufferRole, FrameRings, GpuBuffer};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::target::color::ColorTarget;
use ash_render_core::core::target::color::HDR_FORMAT;

use super::super::config::{BLOOM_LEVELS, BLOOM_PARAMS_SIZE};

const BLOOM_BINDING_TEX0: u32 = 0;
const BLOOM_BINDING_TEX1: u32 = 1;
const BLOOM_BINDING_SAMPLER: u32 = 2;
const BLOOM_BINDING_PARAMS: u32 = 3;

const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// 降采样集：b0 源纹理 + b2 采样器。
pub(crate) static BLOOM_TEX_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "bloom_tex",
    &[
        BindingDesc::new(BLOOM_BINDING_TEX0, DescKind::SampledImage, FS),
        BindingDesc::new(BLOOM_BINDING_SAMPLER, DescKind::Sampler, FS),
    ],
);

/// 升采样集（也是 tonemap 的 bloom 输入集）：b0/b1 两张纹理 + b2 采样器 + b3 参数 UBO。
pub static BLOOM_UP_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "bloom_up",
    &[
        BindingDesc::new(BLOOM_BINDING_TEX0, DescKind::SampledImage, FS),
        BindingDesc::new(BLOOM_BINDING_TEX1, DescKind::SampledImage, FS),
        BindingDesc::new(BLOOM_BINDING_SAMPLER, DescKind::Sampler, FS),
        BindingDesc::new(BLOOM_BINDING_PARAMS, DescKind::UniformBuffer, FS),
    ],
);

/// Bloom 链资源族：`down[N]` + `up[N-1]` + 参数 UBO 帧槽环 + 两套描述符布局（由 `PostGpu` 独占）。
pub(crate) struct BloomTargets {
    device: Device,
    set_layout_tex: vk::DescriptorSetLayout,
    set_layout_up: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets_down: Vec<vk::DescriptorSet>,
    sets_up: Vec<vk::DescriptorSet>,
    sets_params: Vec<vk::DescriptorSet>,
    down: Vec<ColorTarget>,
    up: Vec<ColorTarget>,
    ubos: FrameRings,
    extents: Vec<vk::Extent2D>,
    sampler: vk::Sampler,
    /// `up[0]` 是否已离开 `UNDEFINED` 进入 `SHADER_READ_ONLY_OPTIMAL`（供 Bloom 关闭时首帧安全采样）。
    up0_initialized: bool,
}

impl BloomTargets {
    /// 建资源链：布局 + 采样器 + pool（尺寸无关，只建一次）→ mip 目标 → UBO → 固定描述符集。
    ///
    /// # Errors
    /// 附件/描述符创建失败。
    pub(crate) fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let sharing = ctx.sharing_families();
        let ubos = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            u64::from(BLOOM_PARAMS_SIZE),
            BufferRole::FrameUniform,
            &sharing,
        )?;
        let mut this = Self {
            device: ctx.device.clone(),
            set_layout_tex: vk::DescriptorSetLayout::null(),
            set_layout_up: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sets_down: Vec::new(),
            sets_up: Vec::new(),
            sets_params: Vec::new(),
            down: Vec::new(),
            up: Vec::new(),
            ubos,
            extents: Vec::new(),
            sampler: vk::Sampler::null(),
            up0_initialized: false,
        };
        this.build_static(ctx)?;
        this.allocate_descriptors()?;
        this.build_targets(ctx, extent)?;
        this.update_descriptors()?;
        info!(
            "Bloom 资源就绪: {BLOOM_LEVELS} 级 dual-Kawase（半分辨率起）× {} 帧槽参数 UBO",
            MAX_FRAMES_IN_FLIGHT,
        );
        Ok(this)
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下按新尺寸重建 Bloom 链并原地覆写描述符。
    pub(crate) fn rebuild_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        if extent.width == 0 || extent.height == 0 {
            return Ok(());
        }
        let target_level0 = vk::Extent2D {
            width: (extent.width / 2).max(1),
            height: (extent.height / 2).max(1),
        };
        if self.extents.first() == Some(&target_level0) {
            return Ok(());
        }
        self.up0_initialized = false;
        self.build_targets(ctx, extent)?;
        self.update_descriptors()?;
        debug!(
            "Bloom 链随 swapchain 重建: 级 0 = {}×{}",
            self.extents[0].width, self.extents[0].height,
        );
        Ok(())
    }

    /// `up[0]` 是否已迁移到 `SHADER_READ_ONLY_OPTIMAL`。
    #[must_use]
    pub(crate) fn is_up0_initialized(&self) -> bool {
        self.up0_initialized
    }

    /// 提交成功后标记 `up[0]` 已完成初始布局迁移。
    pub(crate) fn mark_up0_initialized(&mut self) {
        self.up0_initialized = true;
    }

    fn build_targets(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        let mut down = Vec::with_capacity(BLOOM_LEVELS);
        let mut up = Vec::with_capacity(BLOOM_LEVELS - 1);
        let mut extents = Vec::with_capacity(BLOOM_LEVELS);
        let mut w = extent.width;
        let mut h = extent.height;
        for k in 0..BLOOM_LEVELS {
            w = (w / 2).max(1);
            h = (h / 2).max(1);
            let level = vk::Extent2D {
                width: w,
                height: h,
            };
            extents.push(level);
            down.push(ColorTarget::new(
                ctx,
                level,
                HDR_FORMAT,
                false,
                "bloom down",
            )?);
            if k < BLOOM_LEVELS - 1 {
                up.push(ColorTarget::new(
                    ctx,
                    level,
                    HDR_FORMAT,
                    false,
                    "bloom up",
                )?);
            }
        }
        self.down = down;
        self.up = up;
        self.extents = extents;
        Ok(())
    }

    fn build_static(&mut self, ctx: &Context) -> Result<()> {
        unsafe {
            let device = &self.device;
            self.set_layout_tex = BLOOM_TEX_SET_DESC.create(device)?;
            self.set_layout_up = BLOOM_UP_SET_DESC.create(device)?;
            self.sampler = ash_render_core::core::device::sampler::sampler_key(
                &bevy::image::ImageSamplerDescriptor::linear(),
            )
            .create_sampler(device, ctx.max_sampler_anisotropy())?;
            let n = BLOOM_LEVELS as u32;
            let slots = MAX_FRAMES_IN_FLIGHT as u32;
            let sets_total = 2 * (n - 1) * slots + slots;
            let pool_sizes = merged_pool_sizes(&[
                (&BLOOM_TEX_SET_DESC, (n - 1) * slots),
                (&BLOOM_UP_SET_DESC, (n - 1) * slots + slots),
            ]);
            self.pool = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(sets_total)
                    .pool_sizes(&pool_sizes),
                None,
            )?;
            Ok(())
        }
    }

    /// 一次性分配固定数量的 Bloom 描述符集，resize 时仅原地覆写图像绑定。
    fn allocate_descriptors(&mut self) -> Result<()> {
        let device = &self.device;
        let n = BLOOM_LEVELS;
        let slots = MAX_FRAMES_IN_FLIGHT;
        let alloc =
            |layout: vk::DescriptorSetLayout, count: usize| -> Result<Vec<vk::DescriptorSet>> {
                let layouts = vec![layout; count];
                Ok(unsafe {
                    device.allocate_descriptor_sets(
                        &vk::DescriptorSetAllocateInfo::default()
                            .descriptor_pool(self.pool)
                            .set_layouts(&layouts),
                    )?
                })
            };
        self.sets_down = alloc(self.set_layout_tex, (n - 1) * slots)?;
        self.sets_up = alloc(self.set_layout_up, (n - 1) * slots)?;
        self.sets_params = alloc(self.set_layout_up, slots)?;
        Ok(())
    }

    /// 按当前 mip 视图原地更新全部 Bloom 描述符集（不重置描述符池）。
    fn update_descriptors(&self) -> Result<()> {
        let device = &self.device;
        let sampler = self.sampler;
        let n = self.down.len();
        let slots = MAX_FRAMES_IN_FLIGHT;
        let ro = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        for i in 1..n {
            for slot in 0..slots {
                let set_i = (i - 1) * slots + slot;
                let mut writer =
                    DescriptorWriter::new(&BLOOM_TEX_SET_DESC, self.sets_down[set_i]);
                writer.image(BLOOM_BINDING_TEX0, self.down[i - 1].view(), ro);
                writer.sampler(BLOOM_BINDING_SAMPLER, sampler);
                writer.submit(device)?;
            }
        }
        for i in 0..n - 1 {
            for slot in 0..slots {
                let set_i = i * slots + slot;
                let up_src = if i + 1 == n - 1 {
                    self.down[n - 1].view()
                } else {
                    self.up[i + 1].view()
                };
                let mut writer = DescriptorWriter::new(&BLOOM_UP_SET_DESC, self.sets_up[set_i]);
                writer
                    .image(BLOOM_BINDING_TEX0, up_src, ro)
                    .image(BLOOM_BINDING_TEX1, self.down[i].view(), ro)
                    .sampler(BLOOM_BINDING_SAMPLER, sampler)
                    .buffer(BLOOM_BINDING_PARAMS, self.ubos.raw(slot), 0, vk::WHOLE_SIZE);
                writer.submit(device)?;
            }
        }
        for slot in 0..slots {
            let mut writer = DescriptorWriter::new(&BLOOM_UP_SET_DESC, self.sets_params[slot]);
            writer
                .image(BLOOM_BINDING_TEX0, self.up[0].view(), ro)
                .image(BLOOM_BINDING_TEX1, self.up[0].view(), ro)
                .sampler(BLOOM_BINDING_SAMPLER, sampler)
                .buffer(BLOOM_BINDING_PARAMS, self.ubos.raw(slot), 0, vk::WHOLE_SIZE);
            writer.submit(device)?;
        }
        Ok(())
    }

    #[must_use]
    pub(crate) fn up_layout(&self) -> SetLayout {
        SetLayout::new(&BLOOM_UP_SET_DESC, self.set_layout_up)
    }

    #[must_use]
    pub(crate) fn tex_layout(&self) -> SetLayout {
        SetLayout::new(&BLOOM_TEX_SET_DESC, self.set_layout_tex)
    }

    #[must_use]
    pub(crate) fn params_set(&self, slot: usize) -> DescSet {
        DescSet::new(&BLOOM_UP_SET_DESC, self.sets_params[slot])
    }

    #[must_use]
    pub(crate) fn set_down(&self, level: usize, slot: usize) -> DescSet {
        DescSet::new(
            &BLOOM_TEX_SET_DESC,
            self.sets_down[(level - 1) * MAX_FRAMES_IN_FLIGHT + slot],
        )
    }

    #[must_use]
    pub(crate) fn set_up(&self, level: usize, slot: usize) -> DescSet {
        DescSet::new(
            &BLOOM_UP_SET_DESC,
            self.sets_up[level * MAX_FRAMES_IN_FLIGHT + slot],
        )
    }

    pub(crate) fn ubo(&mut self, slot: usize) -> &mut GpuBuffer {
        self.ubos.slot_mut(slot)
    }

    pub(crate) fn level_extent(&self, level: usize) -> vk::Extent2D {
        self.extents[level]
    }

    #[must_use]
    pub(crate) fn down_view(&self, level: usize) -> vk::ImageView {
        self.down[level].view()
    }
    #[must_use]
    pub(crate) fn down_image(&self, level: usize) -> vk::Image {
        self.down[level].image()
    }
    #[must_use]
    pub(crate) fn up_view(&self, level: usize) -> vk::ImageView {
        self.up[level].view()
    }
    #[must_use]
    pub(crate) fn up_image(&self, level: usize) -> vk::Image {
        self.up[level].image()
    }
    #[must_use]
    pub(crate) fn params_buffer(&self, slot: usize) -> BufferHandle {
        self.ubos.raw(slot)
    }
    #[must_use]
    pub(crate) fn sampler(&self) -> vk::Sampler {
        self.sampler
    }
}

impl Drop for BloomTargets {
    fn drop(&mut self) {
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.set_layout_tex != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.set_layout_tex, None);
            }
            if self.set_layout_up != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.set_layout_up, None);
            }
            if self.sampler != vk::Sampler::null() {
                self.device.destroy_sampler(self.sampler, None);
            }
        }
    }
}
