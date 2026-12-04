//! 反射目标族：每帧槽一张半分辨率反射图 + 一张全分辨率 `hdr_copy`。
//!
//! 尺寸分级同 AO 目标（**resize 级**）：布局与描述符池在 [`ReflectionTargets::new`]
//! 建一次，[`ReflectionTargets::ensure`] 只换 image/view 并重写同一批描述符集。
//!
//! 反射图是 [`REFLECTION_FORMAT`]（RGBA16F）：`rgb` = 命中色（HDR 域，已含曝光），
//! `a` = 权重 w（粗糙度/距离/边缘淡出/强度的乘积）。步进 compute 用 storage 写**半分辨率**
//! 那张，合成 pass 用 `textureLoad` 读——所以这张图必须既能 storage 写又能 sampled 读，
//! 走 [`ColorTarget::new_storage_sampled`]（既有两条构造都给不出这个组合）。
//!
//! `hdr_copy` 是普通颜色目标：拷贝 pass 把合成结果写进去，合成 pass 再读它、写回 HDR——
//! 同一张图不能在一步里既采样又写（反馈环），这就是同帧拷贝的全部理由。
//!
//! 关档（[`ReflectionSettings::enabled`] 为 false）时本段整段跳过，所以这里没有 dummy 图：
//! 关档既不解绑集也不进合成 pass 的集序（与 SSAO 的「恒绑 1×1 白」不同，因为 SSR 的
//! 合成是独立 pass 而非主合成的一个分支）。

use ash::{vk, Device};
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::target::color::{ColorTarget, HDR_FORMAT};
use crate::render::{Context, MAX_FRAMES_IN_FLIGHT};

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FRAGMENT: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// 反射图格式：HDR 命中色 + 权重需要一个带 alpha 的浮点格式，与 HDR 中间目标同格式。
pub const REFLECTION_FORMAT: vk::Format = HDR_FORMAT;

/// 反射深度历史格式：RG32F（Vulkan 必备的 storage 格式），两通道都是「到相机的视距
/// （clip.w，米）」：r = 像素看见的表面点（反射面，如地板），g = 步进命中的反射面对应点。
/// r 用于相机/遮挡变化，g 用于场景物体移动（相机不动、物体动）时判历史失效。
pub const HISTORY_DEPTH_FORMAT: vk::Format = vk::Format::R32G32_SFLOAT;

/// 命中面视距键格式（R32F）：零相位步进得到的「反射命中面视距」，解析 pass 用它判历史
/// 命中是否还成立（相机不动、场景物体移动时，表面视距不变而键会变）。
pub const KEY_FORMAT: vk::Format = vk::Format::R32_SFLOAT;

/// 步进 compute 的目标集（每帧槽一套）：
/// - b0 = 半分辨率原始反射结果（RGBA16F：rgb 命中色、a 权重），本帧解析的输入；
/// - b1 = 命中面视距键（R32F，零相位步进），本帧解析的输入。
///
/// 两张都是「本帧中间结果」；解析 pass 用另一套集把它们当采样读，所以两张都要
/// storage 写 + sampled 读两种用途（走 `ColorTarget::new_storage_sampled`）。
pub(crate) static MARCH_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "reflection_march",
    &[
        BindingDesc::new(0, DescKind::StorageImage, COMPUTE),
        BindingDesc::new(1, DescKind::StorageImage, COMPUTE),
    ],
);

/// 解析 compute 集（每帧槽 × 奇偶一套）：
/// - b0/b1 = 本帧原始反射图与命中面键（采样读）；
/// - b2/b3 = 该奇偶的历史颜色+权重、历史视距（采样读，上一帧本槽写的那张）；
/// - b4/b5 = 另一张历史颜色+权重、历史视距（storage 写，下一帧读，同时供本帧合成采样）。
///
/// 历史按「帧槽 × 奇偶」双缓冲：读和写不能是同一张图（同 dispatch 内读写同一 image
/// 是反馈环，校验层直接报 VUID），单张又会被在飞帧同时读写。解析写出的那张就是本帧
/// 的最终反射图（合成 pass 采样它），省掉一张独立的全分辨率中间目标。
pub(crate) static RESOLVE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "reflection_resolve",
    &[
        BindingDesc::new(0, DescKind::SampledImage, COMPUTE),
        BindingDesc::new(1, DescKind::SampledImage, COMPUTE),
        BindingDesc::new(2, DescKind::SampledImage, COMPUTE),
        BindingDesc::new(3, DescKind::SampledImage, COMPUTE),
        BindingDesc::new(4, DescKind::StorageImage, COMPUTE),
        BindingDesc::new(5, DescKind::StorageImage, COMPUTE),
    ],
);

/// 反射合成 pass 的采样集：b0 = 该帧槽的半分辨率反射图，b1 = 该帧槽的 `hdr_copy`。
///
/// 两者都是采样读；放同一个集里是因为它们同寿命、同 resize 时机（一起重建、一起重写描述符）。
pub(crate) static REFLECTION_SAMPLE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "reflection_sample",
    &[
        BindingDesc::new(0, DescKind::SampledImage, FRAGMENT),
        BindingDesc::new(1, DescKind::SampledImage, FRAGMENT),
    ],
);

/// 反射图尺寸 = 全分辨率除以 `scale`（`scale = 2` 即半分辨率，`1` 即全分辨率）。
pub fn resolution_extent(extent: vk::Extent2D, scale: u32) -> vk::Extent2D {
    let d = scale.max(1);
    vk::Extent2D {
        width: extent.width.max(1).div_ceil(d),
        height: extent.height.max(1).div_ceil(d),
    }
}

/// 每帧槽的反射图 + `hdr_copy`，以及按帧槽轮转的描述符集。
///
/// 每帧槽一套是必须的：slot 轮转时上一帧的合成可能还在读反射图与 `hdr_copy`。
#[derive(Resource)]
pub struct ReflectionTargets {
    device: Device,
    march_layout: vk::DescriptorSetLayout,
    march_pool: vk::DescriptorPool,
    resolve_layout: vk::DescriptorSetLayout,
    resolve_pool: vk::DescriptorPool,
    sample_layout: vk::DescriptorSetLayout,
    sample_pool: vk::DescriptorPool,
    half_size: vk::Extent2D,
    full_size: vk::Extent2D,
    /// 反射图分辨率除数（2 = 半分辨率，1 = 全分辨率）；变了就重建。
    scale: u32,
    half: Vec<ColorTarget>,
    copy: Vec<ColorTarget>,
    /// 每帧槽两套历史（奇偶双缓冲）：[槽][parity]。
    history_color: Vec<[ColorTarget; 2]>,
    history_depth: Vec<[ColorTarget; 2]>,
    /// 每帧槽的命中面视距键（R32F，零相位步进；解析 pass 用它判历史命中是否还成立）。
    key: Vec<ColorTarget>,
    march_sets: Vec<vk::DescriptorSet>,
    resolve_sets: Vec<[vk::DescriptorSet; 2]>,
    sample_sets: Vec<[vk::DescriptorSet; 2]>,
    transition_pool: vk::CommandPool,
    /// 最近一次被步进写过的帧槽；`None` = 还没写过（`ssr_stats` 不读）。
    written_slot: Option<usize>,
    /// 每帧槽的时域奇偶：决定本帧读哪张历史、写哪张。
    history_parity: [usize; MAX_FRAMES_IN_FLIGHT],
    /// 每帧槽上一帧的 view_proj（重投影矩阵；未写过时为单位阵）。
    history_prev: [bevy::math::Mat4; MAX_FRAMES_IN_FLIGHT],
    /// 抖动序列的帧号（每帧 +1，与帧槽无关）。
    history_frame: u32,
    /// 每个槽上一帧的相机位姿（位置、朝向），用来估计屏幕运动量。
    prev_pose: [Option<(bevy::math::Vec3, bevy::math::Quat)>; MAX_FRAMES_IN_FLIGHT],
}

impl ReflectionTargets {
    /// 建布局与描述符池（尺寸无关部分）。反射图与 `hdr_copy` 在首次 [`Self::ensure`] 时建。
    ///
    /// # Errors
    /// 布局/池/描述符集创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        let device = &ctx.device;
        let mut this = Self {
            device: device.clone(),
            march_layout: vk::DescriptorSetLayout::null(),
            march_pool: vk::DescriptorPool::null(),
            resolve_layout: vk::DescriptorSetLayout::null(),
            resolve_pool: vk::DescriptorPool::null(),
            sample_layout: vk::DescriptorSetLayout::null(),
            sample_pool: vk::DescriptorPool::null(),
            half_size: vk::Extent2D::default(),
            full_size: vk::Extent2D::default(),
            scale: 2,
            half: Vec::new(),
            copy: Vec::new(),
            history_color: Vec::new(),
            history_depth: Vec::new(),
            key: Vec::new(),
            march_sets: Vec::new(),
            resolve_sets: Vec::new(),
            sample_sets: Vec::new(),
            transition_pool: vk::CommandPool::null(),
            written_slot: None,
            history_parity: [0; MAX_FRAMES_IN_FLIGHT],
            history_prev: [bevy::math::Mat4::IDENTITY; MAX_FRAMES_IN_FLIGHT],
            history_frame: 0,
            prev_pose: [None; MAX_FRAMES_IN_FLIGHT],
        };
        /// 建一套布局 + 池 + `count` 个描述符集。
        fn make_sets(
            device: &Device,
            desc: &SetLayoutDesc,
            count: u32,
        ) -> Result<(
            vk::DescriptorSetLayout,
            vk::DescriptorPool,
            Vec<vk::DescriptorSet>,
        )> {
            let layout = desc.create(device)?;
            let sizes = desc.pool_sizes_vec(count);
            let pool = unsafe {
                device.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(count)
                        .pool_sizes(&sizes),
                    None,
                )?
            };
            let layouts = vec![layout; count as usize];
            let sets = unsafe {
                device.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(pool)
                        .set_layouts(&layouts),
                )?
            };
            Ok((layout, pool, sets))
        }

        let (layout, pool, sets) = make_sets(device, &MARCH_SET_DESC, MAX_FRAMES_IN_FLIGHT as u32)?;
        this.march_layout = layout;
        this.march_pool = pool;
        this.march_sets = sets;
        // 历史按「帧槽 × 奇偶」双缓冲：槽数 × 2 套解析集与合成采样集。
        let (layout, pool, sets) =
            make_sets(device, &RESOLVE_SET_DESC, (MAX_FRAMES_IN_FLIGHT * 2) as u32)?;
        this.resolve_layout = layout;
        this.resolve_pool = pool;
        this.resolve_sets = sets.as_chunks::<2>().0.to_vec();
        let (layout, pool, sets) = make_sets(
            device,
            &REFLECTION_SAMPLE_SET_DESC,
            (MAX_FRAMES_IN_FLIGHT * 2) as u32,
        )?;
        this.sample_layout = layout;
        this.sample_pool = pool;
        this.sample_sets = sets.as_chunks::<2>().0.to_vec();
        Ok(this)
    }

    /// 尺寸变了就重建反射图与 `hdr_copy` 并重写描述符集；同尺寸空操作。
    ///
    /// # Errors
    /// 图/视图/描述符写或布局迁移失败。已建部分仍归 Self，尺寸保持未完成状态；
    /// 下次 `ensure` 清理后重试，或由退出排空之后的 `Drop` 回收。
    pub fn ensure(&mut self, ctx: &Context, extent: vk::Extent2D, scale: u32) -> Result<()> {
        let full_size = vk::Extent2D {
            width: extent.width.max(1),
            height: extent.height.max(1),
        };
        let scale = scale.clamp(1, 4);
        if self.full_size == full_size
            && self.scale == scale
            && !self.half.is_empty()
            && !self.copy.is_empty()
        {
            return Ok(());
        }
        self.scale = scale;
        let device = &ctx.device;
        // 换附件前等 GPU 空闲：在飞帧可能正读旧图（resize 已暂停帧循环，不进每帧路径）。
        unsafe { device.device_wait_idle() }?;
        self.drop_transition_pool();
        self.half.clear();
        self.copy.clear();
        self.key.clear();
        self.written_slot = None;
        let half_size = resolution_extent(full_size, scale);
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            let half = ColorTarget::new_storage_sampled(
                ctx,
                half_size,
                REFLECTION_FORMAT,
                "SSR 半分辨率反射图",
            )?;
            let copy = ColorTarget::new(ctx, full_size, HDR_FORMAT, false, "SSR HDR 拷贝")?;
            self.half.push(half);
            self.copy.push(copy);
            self.history_color.push([
                ColorTarget::new_storage_sampled(
                    ctx,
                    half_size,
                    REFLECTION_FORMAT,
                    "SSR 时域颜色历史 A",
                )?,
                ColorTarget::new_storage_sampled(
                    ctx,
                    half_size,
                    REFLECTION_FORMAT,
                    "SSR 时域颜色历史 B",
                )?,
            ]);
            self.history_depth.push([
                ColorTarget::new_storage_sampled(
                    ctx,
                    half_size,
                    HISTORY_DEPTH_FORMAT,
                    "SSR 时域视距历史 A",
                )?,
                ColorTarget::new_storage_sampled(
                    ctx,
                    half_size,
                    HISTORY_DEPTH_FORMAT,
                    "SSR 时域视距历史 B",
                )?,
            ]);
            self.key.push(ColorTarget::new_storage_sampled(
                ctx,
                half_size,
                KEY_FORMAT,
                "SSR 命中面键",
            )?);
        }
        // 反射图以 UNDEFINED 建好之后一次迁到 GENERAL 并一直留着：步进写、合成读都在
        // GENERAL，省掉每帧布局迁移（同 SSAO 两张 AO 图的做法）。
        let mut images: Vec<vk::Image> = self.half.iter().map(ColorTarget::image).collect();
        images.extend(self.key.iter().map(ColorTarget::image));
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            images.extend(self.history_color[slot].iter().map(ColorTarget::image));
            images.extend(self.history_depth[slot].iter().map(ColorTarget::image));
        }
        self.transition_from_undefined(ctx, &images)?;
        // 历史图清成 0：视距 0 表示「没有可用历史」，颜色 0 只是占位。
        self.clear_images_zero(ctx, half_size)?;
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let mut writer = DescriptorWriter::new(&MARCH_SET_DESC, self.march_sets[slot]);
            writer.image(0, self.half[slot].view(), vk::ImageLayout::GENERAL);
            writer.image(1, self.key[slot].view(), vk::ImageLayout::GENERAL);
            writer.submit(device)?;
            for parity in 0..2usize {
                let other = 1 - parity;
                let mut writer =
                    DescriptorWriter::new(&RESOLVE_SET_DESC, self.resolve_sets[slot][parity]);
                writer.image(0, self.half[slot].view(), vk::ImageLayout::GENERAL);
                writer.image(1, self.key[slot].view(), vk::ImageLayout::GENERAL);
                // 读源 = 上一帧同奇偶写的那张；写目标 = 另一张。
                writer.image(
                    2,
                    self.history_color[slot][parity].view(),
                    vk::ImageLayout::GENERAL,
                );
                writer.image(
                    3,
                    self.history_depth[slot][parity].view(),
                    vk::ImageLayout::GENERAL,
                );
                writer.image(
                    4,
                    self.history_color[slot][other].view(),
                    vk::ImageLayout::GENERAL,
                );
                writer.image(
                    5,
                    self.history_depth[slot][other].view(),
                    vk::ImageLayout::GENERAL,
                );
                writer.submit(device)?;

                // 合成读的是本帧解析刚写出的那张（写目标 = history_color[other]）。
                let mut writer = DescriptorWriter::new(
                    &REFLECTION_SAMPLE_SET_DESC,
                    self.sample_sets[slot][parity],
                );
                writer.image(
                    0,
                    self.history_color[slot][other].view(),
                    vk::ImageLayout::GENERAL,
                );
                // hdr_copy 由拷贝 pass 每帧写成 COLOR_ATTACHMENT_OPTIMAL → SHADER_READ_ONLY，
                // 描述符这里按 SHADER_READ_ONLY 写（帧内屏障负责把布局摆到这个状态）
                writer.image(
                    1,
                    self.copy[slot].view(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                );
                writer.submit(device)?;
            }
        }
        self.half_size = half_size;
        self.full_size = full_size;
        // 重建后历史图已清零：奇偶归零、上一帧矩阵归单位阵，首帧全部判无效。
        self.history_parity = [0; MAX_FRAMES_IN_FLIGHT];
        self.history_prev = [bevy::math::Mat4::IDENTITY; MAX_FRAMES_IN_FLIGHT];
        self.history_frame = 0;
        self.prev_pose = [None; MAX_FRAMES_IN_FLIGHT];
        Ok(())
    }

    /// 一次性把图从 UNDEFINED 迁到 GENERAL（storage/采样都用它）。
    fn transition_from_undefined(&mut self, ctx: &Context, images: &[vk::Image]) -> Result<()> {
        if images.is_empty() {
            return Ok(());
        }
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .base_mip_level(0)
            .level_count(1)
            .base_array_layer(0)
            .layer_count(1);
        let device = &ctx.device;
        self.transition_pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(ctx.queue_family_index)
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            )?
        };
        let pool = self.transition_pool;
        let mut submitted = false;
        let result = unsafe {
            (|| -> Result<()> {
                let cbs = device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )?;
                let cb = cbs[0];
                device.begin_command_buffer(
                    cb,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
                let barriers: Vec<vk::ImageMemoryBarrier> = images
                    .iter()
                    .map(|image| {
                        vk::ImageMemoryBarrier::default()
                            .old_layout(vk::ImageLayout::UNDEFINED)
                            .new_layout(vk::ImageLayout::GENERAL)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .image(*image)
                            .subresource_range(range)
                            .src_access_mask(vk::AccessFlags::empty())
                            .dst_access_mask(
                                vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                            )
                    })
                    .collect();
                device.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &barriers,
                );
                device.end_command_buffer(cb)?;
                let cbs_to_submit = [cb];
                let submit = vk::SubmitInfo::default().command_buffers(&cbs_to_submit);
                device.queue_submit(ctx.queue, &[submit], vk::Fence::null())?;
                submitted = true;
                device.queue_wait_idle(ctx.queue)?;
                Ok(())
            })()
        };
        // 未提交的失败可以立即回收；提交后的等待失败不能假定 GPU 已不再引用池。
        if (!submitted || result.is_ok()) && self.transition_pool != vk::CommandPool::null() {
            unsafe { self.device.destroy_command_pool(self.transition_pool, None) };
            self.transition_pool = vk::CommandPool::null();
        }
        result
    }

    /// 一次性把所有历史图清成 0（GENERAL 布局，建好就调；之后历史视距 0 = 无效）。
    fn clear_images_zero(&mut self, ctx: &Context, _extent: vk::Extent2D) -> Result<()> {
        let device = &ctx.device;
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .base_mip_level(0)
            .level_count(1)
            .base_array_layer(0)
            .layer_count(1);
        let clear = vk::ClearColorValue {
            float32: [0.0, 0.0, 0.0, 0.0],
        };
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(ctx.queue_family_index)
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            )?
        };
        let mut result = Ok(());
        unsafe {
            let done = (|| -> Result<()> {
                let cbs = device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )?;
                let cb = cbs[0];
                device.begin_command_buffer(
                    cb,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
                let mut images: Vec<vk::Image> = Vec::new();
                for slot in 0..MAX_FRAMES_IN_FLIGHT {
                    images.extend(self.history_color[slot].iter().map(ColorTarget::image));
                    images.extend(self.history_depth[slot].iter().map(ColorTarget::image));
                }
                for image in images {
                    device.cmd_clear_color_image(
                        cb,
                        image,
                        vk::ImageLayout::GENERAL,
                        &clear,
                        std::slice::from_ref(&range),
                    );
                }
                device.end_command_buffer(cb)?;
                let cbs_to_submit = [cb];
                let submit = vk::SubmitInfo::default().command_buffers(&cbs_to_submit);
                device.queue_submit(ctx.queue, &[submit], vk::Fence::null())?;
                device.queue_wait_idle(ctx.queue)?;
                Ok(())
            })();
            if done.is_err() {
                result = done;
            }
            device.destroy_command_pool(pool, None);
        }
        result
    }

    /// 指定帧槽与奇偶的历史图句柄数组：`[读颜色, 读视距, 写颜色, 写视距]`（barrier 用）。
    #[must_use]
    pub fn history_images(&self, slot: usize, parity: usize) -> [vk::Image; 4] {
        let other = 1 - parity;
        [
            self.history_color[slot][parity].image(),
            self.history_depth[slot][parity].image(),
            self.history_color[slot][other].image(),
            self.history_depth[slot][other].image(),
        ]
    }

    /// 步进集布局（登记进 `SetLayouts` 给步进管线对账）。
    #[must_use]
    pub fn march_layout(&self) -> SetLayout {
        SetLayout::new(&MARCH_SET_DESC, self.march_layout)
    }

    /// 解析集布局（登记进 `SetLayouts` 给解析管线对账）。
    #[must_use]
    pub fn resolve_layout(&self) -> SetLayout {
        SetLayout::new(&RESOLVE_SET_DESC, self.resolve_layout)
    }

    fn drop_transition_pool(&mut self) {
        if self.transition_pool != vk::CommandPool::null() {
            unsafe { self.device.destroy_command_pool(self.transition_pool, None) };
            self.transition_pool = vk::CommandPool::null();
        }
    }

    /// 采样集布局（登记进 `SetLayouts` 给合成管线对账）。
    #[must_use]
    pub fn sample_layout(&self) -> SetLayout {
        SetLayout::new(&REFLECTION_SAMPLE_SET_DESC, self.sample_layout)
    }

    /// 指定帧槽的步进写目标集（原始反射图 + 命中面键）。
    ///
    /// # Panics
    /// `slot` 必须小于 `MAX_FRAMES_IN_FLIGHT`（由帧池轮转保证）。
    #[must_use]
    pub fn march_set(&self, slot: usize) -> DescSet {
        DescSet::new(&MARCH_SET_DESC, self.march_sets[slot])
    }

    /// 指定帧槽与奇偶的解析集（读历史 + 写另一张历史）。
    ///
    /// # Panics
    /// `slot`/`parity` 必须落在帧池轮转与奇偶（0/1）范围内。
    #[must_use]
    pub fn resolve_set(&self, slot: usize, parity: usize) -> DescSet {
        DescSet::new(&RESOLVE_SET_DESC, self.resolve_sets[slot][parity])
    }

    /// 指定帧槽的步进工作图句柄 `[原始反射图, 命中面键]`（帧内 WAR 屏障用）。
    ///
    /// # Panics
    /// `slot` 必须小于 `MAX_FRAMES_IN_FLIGHT`。
    #[must_use]
    pub fn march_images(&self, slot: usize) -> [vk::Image; 2] {
        [self.half[slot].image(), self.key[slot].image()]
    }

    /// 本帧该槽的时域参数：`(奇偶, 上一帧 view_proj, 抖动序列帧号)`。
    ///
    /// 首帧（或 resize 后）`history_prev` 是单位阵、历史视距全 0，shader 会判无效并直取本帧。
    #[must_use]
    pub fn history_frame(&self, slot: usize) -> (usize, bevy::math::Mat4, u32) {
        (
            self.history_parity[slot],
            self.history_prev[slot],
            self.history_frame,
        )
    }

    /// 该槽上一帧的相机位姿（首帧为 `None`）。
    #[must_use]
    pub fn prev_pose(&self, slot: usize) -> Option<(bevy::math::Vec3, bevy::math::Quat)> {
        self.prev_pose[slot]
    }

    /// 记下该槽本帧的相机位姿（下一帧算运动量用）。
    pub fn set_prev_pose(
        &mut self,
        slot: usize,
        pose: Option<(bevy::math::Vec3, bevy::math::Quat)>,
    ) {
        self.prev_pose[slot] = pose;
    }

    /// 推进该槽的时域状态：奇偶翻转、记下本帧 view_proj。
    pub fn advance_history(&mut self, slot: usize, view_proj: bevy::math::Mat4) {
        self.history_parity[slot] ^= 1;
        self.history_prev[slot] = view_proj;
        self.history_frame = self.history_frame.wrapping_add(1);
    }

    /// 指定帧槽的合成采样集。
    ///
    /// # Panics
    /// `slot` 必须小于 `MAX_FRAMES_IN_FLIGHT`（由帧池轮转保证）。
    #[must_use]
    pub fn sample_set(&self, slot: usize, parity: usize) -> DescSet {
        DescSet::new(&REFLECTION_SAMPLE_SET_DESC, self.sample_sets[slot][parity])
    }

    /// 指定帧槽的 `hdr_copy`（拷贝 pass 的颜色附件、合成 pass 的采样源）。
    ///
    /// # Panics
    /// `slot` 必须小于 `MAX_FRAMES_IN_FLIGHT`。
    #[must_use]
    pub(crate) fn copy_target(&self, slot: usize) -> &ColorTarget {
        &self.copy[slot]
    }

    /// 反射图尺寸（`scale = 2` 时是半分辨率，`1` 时是全分辨率；还没 ensure 过时为零）。
    pub fn half_extent(&self) -> vk::Extent2D {
        self.half_size
    }

    /// 当前反射图分辨率除数（2 = 半分辨率，1 = 全分辨率）。
    pub fn scale(&self) -> u32 {
        self.scale
    }

    /// 全分辨率尺寸（还没 ensure 过时为零）。
    pub fn full_extent(&self) -> vk::Extent2D {
        self.full_size
    }

    /// 提交成功后登记「这个帧槽的反射图是本帧写的」，供 `ssr_stats` 回读。
    pub fn mark_written(&mut self, slot: usize) {
        self.written_slot = Some(slot);
    }

    /// 最近一次被步进写过的帧槽（`ssr_stats` 的回读目标）。
    #[must_use]
    pub fn written_slot(&self) -> Option<usize> {
        self.written_slot
    }

    /// 指定帧槽的反射图句柄（回读用）。
    ///
    /// # Panics
    /// `slot` 必须小于 `MAX_FRAMES_IN_FLIGHT`，且 `ensure` 已跑过。
    #[must_use]
    pub fn image(&self, slot: usize) -> vk::Image {
        self.half[slot].image()
    }

    #[expect(
        dead_code,
        reason = "关档或 extent 为零时宿主不写、回读不取；保留给 10.3.6 的取证脚本按槽取图"
    )]
    #[must_use]
    pub(crate) fn device(&self) -> &Device {
        &self.device
    }
}

impl Drop for ReflectionTargets {
    fn drop(&mut self) {
        // 池与布局归 Self；图由 ColorTarget 自己的 Drop 回收（不等 GPU，退出排空在此之前）。
        self.drop_transition_pool();
        unsafe {
            if self.march_pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.march_pool, None);
            }
            if self.resolve_pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.resolve_pool, None);
            }
            if self.sample_pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.sample_pool, None);
            }
            if self.march_layout != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.march_layout, None);
            }
            if self.resolve_layout != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.resolve_layout, None);
            }
            if self.sample_layout != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.sample_layout, None);
            }
        }
    }
}
