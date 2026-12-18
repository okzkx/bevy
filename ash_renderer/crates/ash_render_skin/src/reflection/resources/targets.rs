//! 反射目标族：每帧槽一张半分辨率反射图、命中面视距键、奇偶双缓冲历史图与全分辨率 `hdr_copy`。
//!
//! 生命周期为 **resize 级**：布局与描述符池在 [`ReflectionTargets::new`] 建一次，
//! [`ReflectionTargets::ensure`] 只换图像并重写同一批描述符集。每次重建前先完整清空旧的
//! `half`/`copy`/`key`/`history_color`/`history_depth` 并将缓存尺寸置零，彻底消除 resize 或
//! 切换 `scale` 时的永久 VRAM 泄漏与旧尺寸越界写风险；首次/重建图像转布局与历史清零合并进
//! 单次 [`init_images_from_undefined`] 提交。

use ash::{vk, Device};

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::core::device::one_shot_image::{init_images_from_undefined, ImageInitOp};
use ash_render_core::core::target::color::{ColorTarget, HDR_FORMAT};

use super::history::HistoryLedger;

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FRAGMENT: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// 反射图格式：HDR 命中色 + 权重 alpha，与 HDR 中间目标同格式。
const REFLECTION_FORMAT: vk::Format = HDR_FORMAT;
/// 反射深度历史格式：r = 表面点视距、g = 命中面视距。
const HISTORY_DEPTH_FORMAT: vk::Format = vk::Format::R32G32_SFLOAT;
/// 命中面视距键格式（R32F，零相位步进）。
const KEY_FORMAT: vk::Format = vk::Format::R32_SFLOAT;

/// 步进 compute 目标集（每帧槽一套）：b0 = 原始反射图，b1 = 命中面视距键。
pub(crate) static MARCH_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "reflection_march",
    &[
        BindingDesc::new(0, DescKind::StorageImage, COMPUTE),
        BindingDesc::new(1, DescKind::StorageImage, COMPUTE),
    ],
);

/// 解析 compute 集（每帧槽 × 奇偶一套）：b0/b1 原始图与键，b2/b3 历史读，b4/b5 历史写。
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

/// 反射合成 pass 采样集：b0 = 最终反射图，b1 = `hdr_copy`。
pub(crate) static REFLECTION_SAMPLE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "reflection_sample",
    &[
        BindingDesc::new(0, DescKind::SampledImage, FRAGMENT),
        BindingDesc::new(1, DescKind::SampledImage, FRAGMENT),
    ],
);

/// 反射图尺寸 = 全分辨率除以 `scale`（`scale = 2` 半分辨率，`1` 全分辨率）。
pub(crate) fn resolution_extent(extent: vk::Extent2D, scale: u32) -> vk::Extent2D {
    let d = scale.max(1);
    vk::Extent2D {
        width: extent.width.max(1).div_ceil(d),
        height: extent.height.max(1).div_ceil(d),
    }
}

/// 单组描述符集布局 + 池 + 已分配集（RAII，Drop 先毁池再毁布局，建期任一步失败零泄漏）。
struct OwnedSetGroup {
    device: Device,
    pool: vk::DescriptorPool,
    layout: vk::DescriptorSetLayout,
    sets: Vec<vk::DescriptorSet>,
}

impl OwnedSetGroup {
    fn new(device: &Device, desc: &SetLayoutDesc, count: u32) -> Result<Self> {
        let layout = desc.create(device)?;
        let sizes = desc.pool_sizes_vec(count);
        let pool = match unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(count)
                    .pool_sizes(&sizes),
                None,
            )
        } {
            Ok(p) => p,
            Err(e) => {
                unsafe { device.destroy_descriptor_set_layout(layout, None) };
                return Err(VulkanError::from(e));
            }
        };
        let mut group = Self {
            device: device.clone(),
            pool,
            layout,
            sets: Vec::new(),
        };
        let layouts = vec![layout; count as usize];
        group.sets = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&layouts),
            )
        }?;
        Ok(group)
    }

    fn layout(&self, desc: &'static SetLayoutDesc) -> SetLayout {
        SetLayout::new(desc, self.layout)
    }
}

impl Drop for OwnedSetGroup {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_descriptor_set_layout(self.layout, None);
        }
    }
}

/// 每次 `ensure()` 重建后所有图像集合应有的槽位数量不变量校验用纯逻辑。
pub(crate) fn needs_rebuild(
    current_full: vk::Extent2D,
    current_scale: u32,
    target_full: vk::Extent2D,
    target_scale: u32,
    slot_counts: [usize; 5],
) -> bool {
    current_full != target_full
        || current_scale != target_scale
        || slot_counts.iter().any(|&c| c != MAX_FRAMES_IN_FLIGHT)
}

/// 每帧槽的反射图、`hdr_copy`、奇偶历史双缓冲与按槽轮转的描述符集。
pub(crate) struct ReflectionTargets {
    // 池与布局先拆，目标图像随后自动 Drop（零手写 Drop）
    march_group: OwnedSetGroup,
    resolve_group: OwnedSetGroup,
    sample_group: OwnedSetGroup,
    half_size: vk::Extent2D,
    full_size: vk::Extent2D,
    scale: u32,
    half: Vec<ColorTarget>,
    copy: Vec<ColorTarget>,
    history_color: Vec<[ColorTarget; 2]>,
    history_depth: Vec<[ColorTarget; 2]>,
    key: Vec<ColorTarget>,
    ledger: HistoryLedger,
}

impl ReflectionTargets {
    /// 建三组尺寸无关的布局、池与描述符集；目标图在首次 [`Self::ensure`] 时建。
    ///
    /// # Errors
    /// 任一布局/池/集创建失败（已建部分由 RAII 自动回收）。
    pub(crate) fn new(ctx: &Context) -> Result<Self> {
        let device = &ctx.device;
        let march_group =
            OwnedSetGroup::new(device, &MARCH_SET_DESC, MAX_FRAMES_IN_FLIGHT as u32)?;
        let resolve_group =
            OwnedSetGroup::new(device, &RESOLVE_SET_DESC, (MAX_FRAMES_IN_FLIGHT * 2) as u32)?;
        let sample_group = OwnedSetGroup::new(
            device,
            &REFLECTION_SAMPLE_SET_DESC,
            (MAX_FRAMES_IN_FLIGHT * 2) as u32,
        )?;
        Ok(Self {
            march_group,
            resolve_group,
            sample_group,
            half_size: vk::Extent2D::default(),
            full_size: vk::Extent2D::default(),
            scale: 2,
            half: Vec::new(),
            copy: Vec::new(),
            history_color: Vec::new(),
            history_depth: Vec::new(),
            key: Vec::new(),
            ledger: HistoryLedger::default(),
        })
    }

    /// 尺寸或 `scale` 变化时重建全部反射图与历史图并重写描述符集；相同时空操作。
    ///
    /// # Errors
    /// 图像创建、一次性转布局清零或描述符更新失败；失败时已清空旧图且缓存尺寸归零，
    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下重建反射目标；同尺寸与 scale 空操作。
    pub(crate) fn ensure_idle(
        &mut self,
        ctx: &Context,
        extent: vk::Extent2D,
        scale: u32,
    ) -> Result<()> {
        let full_size = vk::Extent2D {
            width: extent.width.max(1),
            height: extent.height.max(1),
        };
        let scale = scale.clamp(1, 4);
        let counts = [
            self.half.len(),
            self.copy.len(),
            self.key.len(),
            self.history_color.len(),
            self.history_depth.len(),
        ];
        if !needs_rebuild(self.full_size, self.scale, full_size, scale, counts) {
            return Ok(());
        }
        self.rebuild_targets_inner(ctx, full_size, scale)
    }

    /// 下次 `ensure` 会干净重试，不留半建脏态或泄漏旧历史纹理。
    pub(crate) fn ensure(&mut self, ctx: &Context, extent: vk::Extent2D, scale: u32) -> Result<()> {
        let full_size = vk::Extent2D {
            width: extent.width.max(1),
            height: extent.height.max(1),
        };
        let scale = scale.clamp(1, 4);
        let counts = [
            self.half.len(),
            self.copy.len(),
            self.key.len(),
            self.history_color.len(),
            self.history_depth.len(),
        ];
        if !needs_rebuild(self.full_size, self.scale, full_size, scale, counts) {
            return Ok(());
        }
        unsafe { ctx.device.device_wait_idle() }?;
        self.rebuild_targets_inner(ctx, full_size, scale)
    }

    fn rebuild_targets_inner(
        &mut self,
        ctx: &Context,
        full_size: vk::Extent2D,
        scale: u32,
    ) -> Result<()> {
        let device = &ctx.device;

        // 先完整释放全部五组旧图像并将尺寸置零（P0 修复：history_color/history_depth 必须一并清空！）
        self.half.clear();
        self.copy.clear();
        self.key.clear();
        self.history_color.clear();
        self.history_depth.clear();
        self.half_size = vk::Extent2D::default();
        self.full_size = vk::Extent2D::default();
        self.scale = scale;
        self.ledger.reset();

        let half_size = resolution_extent(full_size, scale);
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            self.half.push(ColorTarget::new_storage_sampled(
                ctx,
                half_size,
                REFLECTION_FORMAT,
                "SSR 半分辨率反射图",
            )?);
            self.copy.push(ColorTarget::new(
                ctx,
                full_size,
                HDR_FORMAT,
                false,
                "SSR HDR 拷贝",
            )?);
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

        // 单次提交完成全部工作图转 GENERAL + 全部历史图清零并转 GENERAL（含收尾可见性屏障）
        let mut init_ops = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT * 6);
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            init_ops.push(ImageInitOp::color(
                self.half[slot].image(),
                vk::ImageLayout::GENERAL,
            ));
            init_ops.push(ImageInitOp::color(
                self.key[slot].image(),
                vk::ImageLayout::GENERAL,
            ));
            for target in &self.history_color[slot] {
                init_ops.push(
                    ImageInitOp::color(target.image(), vk::ImageLayout::GENERAL)
                        .with_clear([0.0; 4]),
                );
            }
            for target in &self.history_depth[slot] {
                init_ops.push(
                    ImageInitOp::color(target.image(), vk::ImageLayout::GENERAL)
                        .with_clear([0.0; 4]),
                );
            }
        }
        init_images_from_undefined(ctx, &init_ops)?;

        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let mut march = DescriptorWriter::new(&MARCH_SET_DESC, self.march_group.sets[slot]);
            march
                .image(0, self.half[slot].view(), vk::ImageLayout::GENERAL)
                .image(1, self.key[slot].view(), vk::ImageLayout::GENERAL);
            march.submit(device)?;

            for parity in 0..2usize {
                let other = 1 - parity;
                let idx = slot * 2 + parity;
                let mut resolve =
                    DescriptorWriter::new(&RESOLVE_SET_DESC, self.resolve_group.sets[idx]);
                resolve
                    .image(0, self.half[slot].view(), vk::ImageLayout::GENERAL)
                    .image(1, self.key[slot].view(), vk::ImageLayout::GENERAL)
                    .image(
                        2,
                        self.history_color[slot][parity].view(),
                        vk::ImageLayout::GENERAL,
                    )
                    .image(
                        3,
                        self.history_depth[slot][parity].view(),
                        vk::ImageLayout::GENERAL,
                    )
                    .image(
                        4,
                        self.history_color[slot][other].view(),
                        vk::ImageLayout::GENERAL,
                    )
                    .image(
                        5,
                        self.history_depth[slot][other].view(),
                        vk::ImageLayout::GENERAL,
                    );
                resolve.submit(device)?;

                let mut sample = DescriptorWriter::new(
                    &REFLECTION_SAMPLE_SET_DESC,
                    self.sample_group.sets[idx],
                );
                sample
                    .image(
                        0,
                        self.history_color[slot][other].view(),
                        vk::ImageLayout::GENERAL,
                    )
                    .image(
                        1,
                        self.copy[slot].view(),
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    );
                sample.submit(device)?;
            }
        }

        // 全部就绪后才发布新尺寸
        self.half_size = half_size;
        self.full_size = full_size;
        Ok(())
    }

    #[must_use]
    pub(crate) fn layouts(&self) -> [SetLayout; 3] {
        [
            self.march_group.layout(&MARCH_SET_DESC),
            self.resolve_group.layout(&RESOLVE_SET_DESC),
            self.sample_group.layout(&REFLECTION_SAMPLE_SET_DESC),
        ]
    }

    #[must_use]
    pub(crate) fn march_set(&self, slot: usize) -> DescSet {
        DescSet::new(&MARCH_SET_DESC, self.march_group.sets[slot])
    }

    #[must_use]
    pub(crate) fn resolve_set(&self, slot: usize, parity: usize) -> DescSet {
        DescSet::new(&RESOLVE_SET_DESC, self.resolve_group.sets[slot * 2 + parity])
    }

    #[must_use]
    pub(crate) fn sample_set(&self, slot: usize, parity: usize) -> DescSet {
        DescSet::new(
            &REFLECTION_SAMPLE_SET_DESC,
            self.sample_group.sets[slot * 2 + parity],
        )
    }

    #[must_use]
    pub(crate) fn history_images(&self, slot: usize, parity: usize) -> [vk::Image; 4] {
        let other = 1 - parity;
        [
            self.history_color[slot][parity].image(),
            self.history_depth[slot][parity].image(),
            self.history_color[slot][other].image(),
            self.history_depth[slot][other].image(),
        ]
    }

    #[must_use]
    pub(crate) fn march_images(&self, slot: usize) -> [vk::Image; 2] {
        [self.half[slot].image(), self.key[slot].image()]
    }

    #[must_use]
    pub(crate) fn copy_target(&self, slot: usize) -> &ColorTarget {
        &self.copy[slot]
    }

    pub(crate) fn half_extent(&self) -> vk::Extent2D {
        self.half_size
    }

    pub(crate) fn full_extent(&self) -> vk::Extent2D {
        self.full_size
    }

    #[must_use]
    pub(crate) fn scale(&self) -> u32 {
        self.scale
    }

    #[must_use]
    pub(crate) fn ledger(&self) -> &HistoryLedger {
        &self.ledger
    }

    pub(crate) fn ledger_mut(&mut self) -> &mut HistoryLedger {
        &mut self.ledger
    }

    /// 安全按槽取原始半分辨率反射图（越界或未建时返回 `None`，绝不 panic）。
    #[must_use]
    pub(crate) fn image_checked(&self, slot: usize) -> Option<vk::Image> {
        self.half.get(slot).map(ColorTarget::image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_rebuild_detects_extent_scale_and_incomplete_slots() {
        let e1 = vk::Extent2D {
            width: 1600,
            height: 900,
        };
        let e2 = vk::Extent2D {
            width: 1280,
            height: 720,
        };
        let full = [MAX_FRAMES_IN_FLIGHT; 5];
        assert!(!needs_rebuild(e1, 2, e1, 2, full));
        assert!(needs_rebuild(e1, 2, e2, 2, full));
        assert!(needs_rebuild(e1, 2, e1, 1, full));
        // 若半建失败或历史数组长度与帧槽不符，必须强制重建
        assert!(needs_rebuild(e1, 2, e1, 2, [2, 2, 2, 4, 4]));
        assert!(needs_rebuild(e1, 2, e1, 2, [0, 0, 0, 0, 0]));
    }
}
