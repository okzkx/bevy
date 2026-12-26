//! 阴影资源总成：5 层深度数组 + 硬件比较采样器 + 缓冲族 + 屏幕遮罩目标族 + 描述符集。

use ash::{vk, Device};
use bevy::log::info;

use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::owned_set_group::OwnedSetGroup;
use ash_render_core::core::binding::set_layout::{DescSet, SetLayout};
use ash_render_core::core::device::buffer::{BufferHandle, GpuBuffer};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};
use ash_render_core::error::Result;

use super::super::config::{ShadowQuality, ShadowQualityPreset, SHADOW_CASCADES};
use super::buffers::{ShadowBuffers, MAX_MASK_CASCADES, SHADOW_COUNTS_SIZE};
use super::depth_array::{ShadowDepthArray, SHADOW_ARRAY_LAYERS};
use super::mask_targets::ShadowMaskTargets;
use super::uniforms::SHADOW_UBO_SIZE;

pub use ash_render_core::core::binding::shared_layouts::{
    SHADOW_BINDING_CMP_SAMPLER, SHADOW_BINDING_CMD0, SHADOW_BINDING_COUNTS,
    SHADOW_BINDING_DOUBLE_SIDED_CMD0, SHADOW_BINDING_MAP_ARRAY, SHADOW_BINDING_MARK0,
    SHADOW_BINDING_MASK_CMD0, SHADOW_BINDING_UNIFORM, SHADOW_SET_DESC,
};

const _: () = assert!(
    SHADOW_CASCADES == 4 && MAX_MASK_CASCADES == 3 && SHADOW_ARRAY_LAYERS == 5,
    "SHADOW_SET_DESC 固定 5 层深度数组 + 4 级单面不透明 + 4 级双面不透明 + 3 级 MASK"
);

/// shadow 资源族（字段声明序即析构序：描述符组先于深度图/遮罩/缓冲释放，零手写 Drop）。
pub struct ShadowTargets {
    set_group: OwnedSetGroup,
    depth_array: ShadowDepthArray,
    mask_targets: ShadowMaskTargets,
    buffers: ShadowBuffers,
    compact: bool,
    /// 各深度数组层是否已完成首次布局迁移（仅在 `on_submitted` 落账）。
    initialized: [bool; SHADOW_ARRAY_LAYERS],
    /// 当前可读 c0 层号（0 或 1），仅当 c0 实际提交重绘后 ping-pong 翻转。
    active_c0_layer: u32,
    /// 各帧槽已经成功提交过 `shadow_build` 的级联掩码（bit c = 1 表示该槽级联 c 标记已写）。
    built_cascades_mask: [u8; MAX_FRAMES_IN_FLIGHT],
}

impl ShadowTargets {
    /// 创建 5 层深度数组、缓冲族、屏幕遮罩目标族与帧槽描述符集。
    pub fn new(ctx: &Context, screen_extent: vk::Extent2D) -> Result<Self> {
        let initial_map_size = ShadowQualityPreset::for_tier(ShadowQuality::default()).map_size;
        let depth_array = ShadowDepthArray::new(ctx, initial_map_size)?;
        let mask_targets = ShadowMaskTargets::new(ctx, screen_extent)?;
        let buffers = ShadowBuffers::new(ctx)?;
        let set_group =
            OwnedSetGroup::new(&ctx.device, &SHADOW_SET_DESC, MAX_FRAMES_IN_FLIGHT as u32)?;
        let this = Self {
            set_group,
            depth_array,
            mask_targets,
            buffers,
            compact: ctx.draw_indirect_count_supported(),
            initialized: [false; SHADOW_ARRAY_LAYERS],
            // 初值 1，首次提交绘制 c0 后翻转至层 0
            active_c0_layer: 1,
            built_cascades_mask: [0; MAX_FRAMES_IN_FLIGHT],
        };
        this.write_all_sets(&ctx.device)?;
        info!(
            "shadow 资源就绪: 5 层 {:?} 深度数组 {}²（{:.1} MiB，layer 0/1 双缓冲 c0 + layer 2..4 持久 c1..c3）\
             + 全屏 R8_UNORM ShadowMask {}×{} × {} 帧槽（UBO {SHADOW_UBO_SIZE}B / drawIndirectCount={} / 计数 {SHADOW_COUNTS_SIZE}B）",
            this.depth_array.format(),
            this.depth_array.map_size(),
            this.depth_array.vram_bytes() as f64 / (1024.0 * 1024.0),
            this.mask_targets.extent().width,
            this.mask_targets.extent().height,
            MAX_FRAMES_IN_FLIGHT,
            this.compact,
        );
        Ok(this)
    }

    fn write_all_sets(&self, device: &Device) -> Result<()> {
        for slot in 0..MAX_FRAMES_IN_FLIGHT {
            let mut writer = DescriptorWriter::new(&SHADOW_SET_DESC, self.set_group.raw_set(slot));
            writer.buffer(
                SHADOW_BINDING_UNIFORM,
                self.buffers.ubos.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            writer.image(
                SHADOW_BINDING_MAP_ARRAY,
                self.depth_array.array_view(),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            writer.sampler(SHADOW_BINDING_CMP_SAMPLER, self.depth_array.cmp_sampler());
            writer.buffer(
                SHADOW_BINDING_MARK0,
                self.buffers.marks.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            writer.buffer(
                SHADOW_BINDING_COUNTS,
                self.buffers.counts.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            for c in 0..SHADOW_CASCADES {
                writer.buffer(
                    SHADOW_BINDING_CMD0 + c as u32,
                    self.buffers.commands[c].raw(slot),
                    0,
                    vk::WHOLE_SIZE,
                );
                writer.buffer(
                    SHADOW_BINDING_DOUBLE_SIDED_CMD0 + c as u32,
                    self.buffers.double_sided_commands[c].raw(slot),
                    0,
                    vk::WHOLE_SIZE,
                );
            }
            for (c, ring) in self.buffers.mask_commands.iter().enumerate() {
                writer.buffer(
                    SHADOW_BINDING_MASK_CMD0 + c as u32,
                    ring.raw(slot),
                    0,
                    vk::WHOLE_SIZE,
                );
            }
            writer.submit(device)?;
        }
        Ok(())
    }

    /// 质量档位切换导致深度图分辨率变化时重建 5 层深度数组并重绑描述符；返回是否发生重建。
    pub fn ensure_map_size(&mut self, ctx: &Context, map_size: u32) -> Result<bool> {
        let size = map_size.max(64);
        if self.depth_array.map_size() == size {
            return Ok(false);
        }
        unsafe { ctx.device.device_wait_idle() }?;
        let rebuilt = ShadowDepthArray::new(ctx, size)?;
        self.depth_array = rebuilt;
        self.initialized = [false; SHADOW_ARRAY_LAYERS];
        self.active_c0_layer = 1;
        self.built_cascades_mask = [0; MAX_FRAMES_IN_FLIGHT];
        self.write_all_sets(&ctx.device)?;
        info!(
            "shadow 深度数组热切至 {}² {:?}（{:.1} MiB）",
            self.depth_array.map_size(),
            self.depth_array.format(),
            self.depth_array.vram_bytes() as f64 / (1024.0 * 1024.0),
        );
        Ok(true)
    }

    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下幂等重建屏幕阴影遮罩目标族。
    pub fn ensure_screen_extent_idle(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.mask_targets.ensure_idle(ctx, extent)
    }

    /// 窗口尺寸变化时幂等重建屏幕阴影遮罩目标族。
    pub fn ensure_screen_extent(&mut self, ctx: &Context, extent: vk::Extent2D) -> Result<()> {
        self.mask_targets.ensure(ctx, extent)
    }

    /// 清空各帧槽已建级联掩码（场景卸载/缓存失效时防旧标记误判）。
    pub fn clear_built_cascades(&mut self) {
        self.built_cascades_mask = [0; MAX_FRAMES_IN_FLIGHT];
    }

    #[must_use]
    pub fn built_cascades_mask(&self, slot: usize) -> u8 {
        self.built_cascades_mask.get(slot).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.set_group.layout()
    }

    #[must_use]
    pub fn mask_set_layout(&self) -> SetLayout {
        self.mask_targets.set_layout()
    }

    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        self.set_group.set(slot)
    }

    #[must_use]
    pub fn mask_targets(&self) -> &ShadowMaskTargets {
        &self.mask_targets
    }

    pub fn ubo(&mut self, slot: usize) -> &mut GpuBuffer {
        self.buffers.ubo(slot)
    }

    #[must_use]
    pub fn ubo_ref(&self, slot: usize) -> &GpuBuffer {
        self.buffers.ubo_ref(slot)
    }

    #[must_use]
    pub fn mark_handle(&self, slot: usize) -> BufferHandle {
        self.buffers.mark_handle(slot)
    }

    #[must_use]
    pub fn counts(&self, slot: usize) -> BufferHandle {
        self.buffers.counts(slot)
    }

    #[must_use]
    pub fn counts_readback(&self, slot: usize) -> BufferHandle {
        self.buffers.counts_readback(slot)
    }

    #[must_use]
    pub fn counts_readback_ref(&self, slot: usize) -> &GpuBuffer {
        self.buffers.counts_readback_ref(slot)
    }

    #[must_use]
    pub fn compact(&self) -> bool {
        self.compact
    }

    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    #[must_use]
    pub fn command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.buffers.command(slot, cascade)
    }

    #[must_use]
    pub fn double_sided_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.buffers.double_sided_command(slot, cascade)
    }

    #[must_use]
    pub fn mask_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.buffers.mask_command(slot, cascade)
    }

    #[must_use]
    pub fn depth_array_image(&self) -> vk::Image {
        self.depth_array.image()
    }

    #[must_use]
    pub fn depth_format(&self) -> vk::Format {
        self.depth_array.format()
    }

    #[must_use]
    pub fn depth_format_label(&self) -> &'static str {
        match self.depth_array.format() {
            vk::Format::D16_UNORM => "D16_UNORM",
            vk::Format::D32_SFLOAT => "D32_SFLOAT",
            _ => "UNKNOWN",
        }
    }

    #[must_use]
    pub fn depth_vram_bytes(&self) -> u64 {
        self.depth_array.vram_bytes()
    }

    #[must_use]
    pub fn map_size(&self) -> u32 {
        self.depth_array.map_size()
    }

    /// 预计算本帧应写/应读的 c0 层号（0 或 1），不提前修改状态，提交成功后由 [`Self::commit_submitted`] 落账。
    #[must_use]
    pub fn peek_c0_layer(&self, c0_dirty: bool) -> u32 {
        if c0_dirty {
            self.active_c0_layer ^ 1
        } else {
            self.active_c0_layer
        }
    }

    /// 取四个级联本帧对应的单层深度附件视图（c0 走 `c0_layer`，c1..c3 走 layer 2..4）。
    #[must_use]
    pub fn cascade_views(&self, c0_layer: u32) -> [vk::ImageView; SHADOW_CASCADES] {
        [
            self.depth_array.layer_view(c0_layer as usize),
            self.depth_array.layer_view(2),
            self.depth_array.layer_view(3),
            self.depth_array.layer_view(4),
        ]
    }

    /// 预读取 5 层中尚需首次布局迁移的层掩码（bit 0..4），不提前置位。
    #[must_use]
    pub fn peek_uninitialized_mask(&self) -> u8 {
        let mut mask = 0u8;
        for (layer, &init) in self.initialized.iter().enumerate() {
            if !init {
                mask |= 1u8 << layer;
            }
        }
        mask
    }

    /// 仅在 `queue_submit` 成功后落账首次初始化掩码、双缓冲 c0 层号与各帧槽已建级联掩码。
    /// CSM 停跑或清空缓存时整体清零掩码；重算脏级联时先清除其他帧槽上的对应位，防止错帧对账误报。
    pub fn commit_submitted(
        &mut self,
        slot: usize,
        init_mask: u8,
        c0_layer: u32,
        dirty_mask: u8,
        clear_built: bool,
    ) {
        for (layer, init) in self.initialized.iter_mut().enumerate() {
            if (init_mask & (1u8 << layer)) != 0 {
                *init = true;
            }
        }
        self.active_c0_layer = c0_layer;
        update_built_cascades_mask(&mut self.built_cascades_mask, slot, dirty_mask, clear_built);
    }
}

/// 纯规则更新各帧槽已建级联掩码：停跑清全槽；更新脏位时失效其余帧槽同位并置位本槽。
fn update_built_cascades_mask(
    masks: &mut [u8; MAX_FRAMES_IN_FLIGHT],
    slot: usize,
    dirty_mask: u8,
    clear_built: bool,
) {
    if clear_built {
        *masks = [0; MAX_FRAMES_IN_FLIGHT];
    } else if slot < MAX_FRAMES_IN_FLIGHT && dirty_mask != 0 {
        for (other, mask) in masks.iter_mut().enumerate() {
            if other != slot {
                *mask &= !dirty_mask;
            }
        }
        masks[slot] |= dirty_mask;
    }
}

#[cfg(test)]
mod tests {
    use super::{update_built_cascades_mask, MAX_FRAMES_IN_FLIGHT};

    #[test]
    fn built_cascades_mask_invalidates_other_slots_and_clears_when_inactive() {
        let mut masks = [0u8; MAX_FRAMES_IN_FLIGHT];
        update_built_cascades_mask(&mut masks, 0, 0b1111, false);
        assert_eq!(masks[0], 0b1111);
        if MAX_FRAMES_IN_FLIGHT > 1 {
            assert_eq!(masks[1], 0);
            // 另一槽更新 c0 后，槽 0 的 c0 须同步失效而 c1..c3 保留。
            update_built_cascades_mask(&mut masks, 1, 0b0001, false);
            assert_eq!(masks[0], 0b1110);
            assert_eq!(masks[1], 0b0001);
            // 静止跳过（dirty_mask=0）不误清已有合法掩码。
            update_built_cascades_mask(&mut masks, 0, 0, false);
            assert_eq!(masks[0], 0b1110);
            assert_eq!(masks[1], 0b0001);
        }
        // CSM 停跑/空场时清零全部帧槽。
        update_built_cascades_mask(&mut masks, 0, 0, true);
        assert_eq!(masks, [0; MAX_FRAMES_IN_FLIGHT]);
    }
}
