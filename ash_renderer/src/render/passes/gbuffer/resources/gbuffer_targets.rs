//! G-buffer 与 HDR 中间目标：不透明物体写入的附件，加合成与透明层共用的 HDR
//! 落色目标；每帧槽一套，随 swapchain 尺寸重建。
//!
//! 附件布局（逻辑槽号固定，后续插入不改既有槽号；槽 2 预留给 motion vectors，
//! 不分配，所以 matparam 的颜色附件下标是 2）：
//!
//! | 槽 | 附件下标 | 附件 | 格式 | 语义 |
//! |---|---|---|---|---|
//! | 0 | 0 | albedo | R8G8B8A8_UNORM | 线性反照率（贴图采样 × base_color，sRGB 解码在采样端） |
//! | 1 | 1 | normal | R16G16B16A16_SFLOAT | 世界空间法线 xyz 直存（w 未用） |
//! | 2 | — | motion vectors | 不分配 | 预留 |
//! | 3 | 2 | matparam | R8G8B8A8_UNORM | 材质标量：r=metallic / g=AO / b=perceptualRoughness / a=reflectance |
//! | 4 | 3 | emissive | R16G16B16A16_SFLOAT | 自发光（贴图 rgb × 因子，线性域，可超 1） |
//! | — | 深度 | depth | D32_SFLOAT | reverse-Z 深度（本体按帧槽在 [`crate::render::core::target::depth`]） |
//!
//! ## 生命周期不变量
//! - **进程级（只建一次，resize 绝不销毁重建）**：`set_layout`（管线 layout 引用）、
//!   静态 `sampler`（clamp-to-edge 双线性）与 `pool`（resize 时 `reset_descriptor_pool` 复用）。
//! - **resize 级**：每帧槽 5 张 `ColorTarget` 与描述符集绑定内容（随新视图重写）。

use ash::{vk, Device};
use bevy::log::{debug, info};

use crate::common::error::{Result, VulkanError};
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::device::context::Context;
use crate::render::core::device::sampler::anisotropy_settings;
use crate::render::core::target::color::{ColorTarget, HDR_FORMAT};

/// albedo 附件格式：存采样时已解码的线性反照率；sRGB 编码只在最终写 swapchain 时做一次。
pub const ALBEDO_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// normal 附件格式：世界空间法线 xyz 直存，half 精度。
pub const NORMAL_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

/// matparam 附件格式：r=metallic / g=AO / b=perceptualRoughness / a=reflectance。
pub const MATPARAM_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// 自发光附件格式：线性域 rgb，可超过 1（贴图 × 因子后原样进 HDR，不随曝光锚缩放）。
pub const EMISSIVE_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

/// 采样集 binding 编号（合成、Bloom prefilter、SSAO、SSR、GI、Shadow 与 present tonemap 共用）。
const SAMPLED_BINDING_ALBEDO: u32 = 0;
const SAMPLED_BINDING_NORMAL: u32 = 1;
const SAMPLED_BINDING_HDR: u32 = 2;
const SAMPLED_BINDING_DEPTH: u32 = 3;
const SAMPLED_BINDING_SAMPLER: u32 = 4;
const SAMPLED_BINDING_MATPARAM: u32 = 5;
const SAMPLED_BINDING_EMISSIVE: u32 = 6;

const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;
const FS_CS: vk::ShaderStageFlags =
    crate::render::core::binding::set_layout::stages(&[FS, vk::ShaderStageFlags::COMPUTE]);

/// G-buffer 采样集：六张附件视图 + 一个共享采样器，片元与 compute 阶段读。
pub(crate) static GBUFFER_SAMPLED_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "gbuffer_sampled",
    &[
        BindingDesc::new(SAMPLED_BINDING_ALBEDO, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SAMPLED_BINDING_NORMAL, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SAMPLED_BINDING_HDR, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SAMPLED_BINDING_DEPTH, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SAMPLED_BINDING_MATPARAM, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SAMPLED_BINDING_EMISSIVE, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SAMPLED_BINDING_SAMPLER, DescKind::Sampler, FS_CS),
    ],
);

/// 每帧槽一份的 G-buffer 附件（在飞两帧并发写各自槽位）。
struct GBufferSlot {
    albedo: ColorTarget,
    normal: ColorTarget,
    matparam: ColorTarget,
    emissive: ColorTarget,
    hdr: ColorTarget,
}

/// G-buffer 附件 + HDR 中间目标（×`MAX_FRAMES_IN_FLIGHT` 帧槽）+ 采样描述符集。
pub struct GBufferTargets {
    device: Device,
    extent: vk::Extent2D,
    slots: Vec<GBufferSlot>,
    /// 采样集布局（进程级，只建一次，resize 绝不重建）。
    set_layout: vk::DescriptorSetLayout,
    /// 描述符池（进程级，resize 时通过 `reset_descriptor_pool` 原地复用，不销毁重建）。
    pool: vk::DescriptorPool,
    pool_capacity: usize,
    /// 采样集，与帧槽一一对应。
    sets: Vec<vk::DescriptorSet>,
    /// 附件采样共用的静态线性采样器（进程级，clamp-to-edge，只建一次）。
    sampler: vk::Sampler,
}

impl GBufferTargets {
    /// 每帧槽建 albedo/normal/matparam/emissive/hdr 五张目标并写好采样集。
    /// `set_layout`、`sampler` 与 `pool` 在此处一次性建立，后续 resize 原地复用。
    ///
    /// # Errors
    /// 格式 feature 不足、Vulkan 创建/分配失败、描述符集分配/写入失败。
    pub fn new(ctx: &Context, extent: vk::Extent2D, depth_views: &[vk::ImageView]) -> Result<Self> {
        let device = &ctx.device;
        let slot_count = depth_views.len();
        let set_layout = GBUFFER_SAMPLED_SET_DESC.create(device)?;
        let sampler = match create_static_sampler(ctx) {
            Ok(s) => s,
            Err(e) => {
                unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(e);
            }
        };
        let pool = match create_sampled_pool(device, slot_count) {
            Ok(p) => p,
            Err(e) => {
                unsafe {
                    device.destroy_sampler(sampler, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(e);
            }
        };

        let mut this = Self {
            device: device.clone(),
            extent: vk::Extent2D::default(),
            slots: Vec::new(),
            set_layout,
            pool,
            pool_capacity: slot_count,
            sets: Vec::new(),
            sampler,
        };
        this.rebuild_slot_targets(ctx, extent, depth_views)?;
        info!(
            "G-buffer 附件就绪: albedo {ALBEDO_FORMAT:?} + normal {NORMAL_FORMAT:?} + matparam {MATPARAM_FORMAT:?} \
             + emissive {EMISSIVE_FORMAT:?} + HDR {HDR_FORMAT:?} \
             × {slot_count} 帧槽（静态采样器与描述符池进程级常驻，motion vectors 留位不分配）",
        );
        Ok(this)
    }

    /// 采样集布局（登记给管线组装）。
    #[must_use]
    pub fn sampled_layout(&self) -> SetLayout {
        SetLayout::new(&GBUFFER_SAMPLED_SET_DESC, self.set_layout)
    }

    /// 第 `slot` 帧槽的采样集。
    #[must_use]
    pub fn sampled_set(&self, slot: usize) -> DescSet {
        DescSet::new(&GBUFFER_SAMPLED_SET_DESC, self.sets[slot])
    }

    /// 第 `slot` 帧槽的四张 G-buffer 颜色附件视图（顺序：`[albedo, normal, matparam, emissive]`）。
    #[must_use]
    pub fn gbuffer_views(&self, slot: usize) -> [vk::ImageView; 4] {
        let s = &self.slots[slot];
        [
            s.albedo.view(),
            s.normal.view(),
            s.matparam.view(),
            s.emissive.view(),
        ]
    }

    /// 第 `slot` 帧槽的四张 G-buffer 颜色图像句柄（顺序：`[albedo, normal, matparam, emissive]`）。
    #[must_use]
    pub fn gbuffer_images(&self, slot: usize) -> [vk::Image; 4] {
        let s = &self.slots[slot];
        [
            s.albedo.image(),
            s.normal.image(),
            s.matparam.image(),
            s.emissive.image(),
        ]
    }

    /// 第 `slot` 帧槽进场需清屏转附件的全部五张图像（4 MRT + HDR 中间目标）。
    #[must_use]
    pub fn entry_images(&self, slot: usize) -> [vk::Image; 5] {
        let s = &self.slots[slot];
        [
            s.albedo.image(),
            s.normal.image(),
            s.matparam.image(),
            s.emissive.image(),
            s.hdr.image(),
        ]
    }

    /// 第 `slot` 帧槽的 HDR 中间目标视图（合成/透明层颜色附件 0）。
    #[must_use]
    pub fn hdr_view(&self, slot: usize) -> vk::ImageView {
        self.slots[slot].hdr.view()
    }

    /// 进程级共享线性采样器（present 与颜色校验沿用同一个，保证采样核一致）。
    #[must_use]
    pub fn sampler(&self) -> vk::Sampler {
        self.sampler
    }

    /// 第 `slot` 帧槽的 albedo image 句柄（探针读回用）。
    #[must_use]
    pub fn albedo_image(&self, slot: usize) -> vk::Image {
        self.slots[slot].albedo.image()
    }

    /// 第 `slot` 帧槽的 normal image 句柄（探针读回用）。
    #[must_use]
    pub fn normal_image(&self, slot: usize) -> vk::Image {
        self.slots[slot].normal.image()
    }

    /// 第 `slot` 帧槽的 matparam image 句柄（探针读回用）。
    #[must_use]
    pub fn matparam_image(&self, slot: usize) -> vk::Image {
        self.slots[slot].matparam.image()
    }

    /// 第 `slot` 帧槽的 HDR image 句柄（布局屏障用）。
    #[must_use]
    pub fn hdr_image(&self, slot: usize) -> vk::Image {
        self.slots[slot].hdr.image()
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下随新尺寸重建 G-buffer 目标。
    pub fn rebuild_idle(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_views: &[vk::ImageView],
    ) -> Result<()> {
        if self.extent == extent {
            return Ok(());
        }
        let layout_before = self.set_layout;
        let sampler_before = self.sampler;
        let pool_before = self.pool;
        let same_capacity = depth_views.len() <= self.pool_capacity;

        // 先清尺寸态与旧目标，避免半建失败后误判 extent 已就绪。
        self.extent = vk::Extent2D::default();
        self.slots.clear();
        self.sets.clear();
        if same_capacity {
            unsafe {
                ctx.device
                    .reset_descriptor_pool(self.pool, vk::DescriptorPoolResetFlags::empty())?;
            }
        } else {
            let new_pool = create_sampled_pool(&ctx.device, depth_views.len())?;
            unsafe { ctx.device.destroy_descriptor_pool(self.pool, None) };
            self.pool = new_pool;
            self.pool_capacity = depth_views.len();
        }
        self.rebuild_slot_targets(ctx, extent, depth_views)?;

        debug_assert_eq!(
            layout_before, self.set_layout,
            "resize 不得重建 G-buffer 采样集布局"
        );
        debug_assert_eq!(
            sampler_before, self.sampler,
            "resize 不得重建静态 G-buffer 采样器"
        );
        if same_capacity {
            debug_assert_eq!(
                pool_before, self.pool,
                "同帧槽数 resize 必须原地复用描述符池"
            );
        }
        debug!(
            "G-buffer 附件随 swapchain 重建: {}x{} × {} 帧槽（静态采样器与池复用）",
            extent.width,
            extent.height,
            depth_views.len(),
        );
        Ok(())
    }

    /// 随 swapchain 尺寸重建（extent 没变直接返回）：仅重建附件并 `reset_descriptor_pool`
    /// 重写采样集，`set_layout`、`sampler` 与常规 `pool` 句柄全程保持不变。
    ///
    /// # Errors
    /// 等待排空、池重置或新附件创建失败。
    pub fn rebuild(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_views: &[vk::ImageView],
    ) -> Result<()> {
        if self.extent == extent {
            return Ok(());
        }
        unsafe { ctx.device.device_wait_idle() }?;
        self.rebuild_idle(ctx, extent, depth_views)
    }

    fn rebuild_slot_targets(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        depth_views: &[vk::ImageView],
    ) -> Result<()> {
        let slots = (0..depth_views.len())
            .map(|_| {
                Ok(GBufferSlot {
                    albedo: ColorTarget::new(ctx, extent, ALBEDO_FORMAT, false, "G-buffer albedo")?,
                    normal: ColorTarget::new(ctx, extent, NORMAL_FORMAT, false, "G-buffer normal")?,
                    matparam: ColorTarget::new(
                        ctx,
                        extent,
                        MATPARAM_FORMAT,
                        false,
                        "G-buffer matparam",
                    )?,
                    emissive: ColorTarget::new(
                        ctx,
                        extent,
                        EMISSIVE_FORMAT,
                        false,
                        "G-buffer emissive",
                    )?,
                    hdr: ColorTarget::new(ctx, extent, HDR_FORMAT, true, "HDR 中间目标")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        let layouts = vec![self.set_layout; depth_views.len()];
        let sets = unsafe {
            ctx.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(&layouts),
            )
        }
        .map_err(VulkanError::Vk)?;

        for ((set, slot), depth_view) in sets.iter().zip(&slots).zip(depth_views) {
            let mut writer = DescriptorWriter::new(&GBUFFER_SAMPLED_SET_DESC, *set);
            writer
                .image(
                    SAMPLED_BINDING_ALBEDO,
                    slot.albedo.view(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
                .image(
                    SAMPLED_BINDING_NORMAL,
                    slot.normal.view(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
                .image(
                    SAMPLED_BINDING_HDR,
                    slot.hdr.view(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
                // 深度布局须与帧编排转只读的目标布局一致（DEPTH_STENCIL_READ_ONLY），否则 VUID-00344
                .image(
                    SAMPLED_BINDING_DEPTH,
                    *depth_view,
                    vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
                )
                .image(
                    SAMPLED_BINDING_MATPARAM,
                    slot.matparam.view(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
                .image(
                    SAMPLED_BINDING_EMISSIVE,
                    slot.emissive.view(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
                .sampler(SAMPLED_BINDING_SAMPLER, self.sampler);
            writer.submit(&ctx.device)?;
        }

        self.extent = extent;
        self.slots = slots;
        self.sets = sets;
        info!(
            "G-buffer 采样集就绪: b0 albedo / b1 normal / b2 hdr / b3 depth / b4 线性采样器 / b5 matparam / b6 emissive × {} 帧槽（{}x{}）",
            depth_views.len(),
            extent.width,
            extent.height,
        );
        Ok(())
    }
}

impl Drop for GBufferTargets {
    fn drop(&mut self) {
        // 不等 GPU：重建路径的等待在 rebuild，退出排空在 teardown
        self.slots.clear();
        self.sets.clear();
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
                self.pool = vk::DescriptorPool::null();
            }
            if self.sampler != vk::Sampler::null() {
                self.device.destroy_sampler(self.sampler, None);
                self.sampler = vk::Sampler::null();
            }
            if self.set_layout != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.set_layout, None);
                self.set_layout = vk::DescriptorSetLayout::null();
            }
        }
    }
}

fn create_sampled_pool(device: &Device, slot_count: usize) -> Result<vk::DescriptorPool> {
    let count = slot_count as u32;
    let pool_sizes = GBUFFER_SAMPLED_SET_DESC.pool_sizes_vec(count);
    let pool = unsafe {
        device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(count)
                .pool_sizes(&pool_sizes),
            None,
        )
    }?;
    Ok(pool)
}

fn create_static_sampler(ctx: &Context) -> Result<vk::Sampler> {
    let (anisotropy_enable, max_anisotropy) = anisotropy_settings(
        ctx.max_sampler_anisotropy(),
        vk::Filter::LINEAR,
        vk::Filter::LINEAR,
    );
    let sampler = unsafe {
        ctx.device.create_sampler(
            &vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .anisotropy_enable(anisotropy_enable)
                .max_anisotropy(max_anisotropy),
            None,
        )
    }?;
    Ok(sampler)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 锁定 GBUFFER_SAMPLED_SET_DESC 槽位契约，避免冲击下游全部着色器（lighting/ssao/reflection/gi/shadow/post）。
    #[test]
    fn gbuffer_sampled_set_binding_slots_are_stable() {
        let bindings = GBUFFER_SAMPLED_SET_DESC.bindings;
        assert_eq!(bindings.len(), 7);
        let slots: Vec<u32> = bindings.iter().map(|b| b.binding).collect();
        assert_eq!(slots, vec![0, 1, 2, 3, 5, 6, 4]);
        assert!(matches!(bindings[6].kind, DescKind::Sampler));
    }
}
