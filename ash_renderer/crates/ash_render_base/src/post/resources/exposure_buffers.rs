//! 自动曝光 GPU 缓冲资源族：参数 UBO 环、`DeviceStorage` 测光环、单份跨帧共享适应状态、
//! 按帧槽只读回读镜像环与恒定中性状态集。

use ash::{vk, Device};

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::descriptor_pool::allocate_descriptor_sets_with_pool;
use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
use ash_render_core::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use ash_render_core::core::device::buffer::{BufferHandle, BufferRole, FrameRings, GpuBuffer};
use ash_render_core::core::device::context::{Context, MAX_FRAMES_IN_FLIGHT};

use super::super::config::{
    neutral_state_bytes, pack_exposure_params, ExposureParamsData, EXPOSURE_MEASURE_BYTES,
    EXPOSURE_PARAMS_SIZE, EXPOSURE_STATE_BYTES,
};

const COMPUTE: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

/// 测光 + 适应共用的描述符集：b0 参数 UBO / b1 HDR / b2 tile 均值 / b3 单份共享适应状态。
pub(crate) static EXPOSURE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "exposure",
    &[
        BindingDesc::new(0, DescKind::UniformBuffer, COMPUTE),
        BindingDesc::new(1, DescKind::SampledImage, COMPUTE),
        BindingDesc::new(2, DescKind::StorageBuffer, COMPUTE),
        BindingDesc::new(3, DescKind::StorageBuffer, COMPUTE),
    ],
);

/// 只给 tonemap 读适应结果（b0 = state 的 storage buffer）。
pub(crate) static EXPOSURE_STATE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "exposure_state",
    &[BindingDesc::new(
        0,
        DescKind::StorageBuffer,
        stages(&[vk::ShaderStageFlags::FRAGMENT]),
    )],
);

/// 曝光资源族（由 `PostGpu` 独占）：全帧共享单份显存适应状态消除奇偶闪烁，配帧槽只读镜像供 BRP 零阻塞读。
pub(crate) struct ExposureTargets {
    device: Device,
    params_layout: vk::DescriptorSetLayout,
    state_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    params: FrameRings,
    measures: FrameRings,
    /// 单份跨帧共享的 GPU 适应状态缓冲（`DeviceStorage`，由命令缓冲内屏障与 `cmd_fill_buffer` 维护）。
    state_gpu: GpuBuffer,
    /// 按帧槽异步拷贝落点的主机可读镜像，供 BRP 等槽 fence 后无锁读回。
    state_readbacks: FrameRings,
    sets: Vec<vk::DescriptorSet>,
    state_sets: Vec<vk::DescriptorSet>,
    neutral: GpuBuffer,
    neutral_set: vk::DescriptorSet,
    bound_hdr: Vec<vk::ImageView>,
    last_submitted_slot: Option<usize>,
    /// 首次启动或场景卸载后置位：下一次曝光提交前在命令缓冲内清零 `state_gpu`，令新场首帧瞬时对齐亮度。
    reset_pending: bool,
}

impl Drop for ExposureTargets {
    fn drop(&mut self) {
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.params_layout != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.params_layout, None);
            }
            if self.state_layout != vk::DescriptorSetLayout::null() {
                self.device
                    .destroy_descriptor_set_layout(self.state_layout, None);
            }
        }
    }
}

impl ExposureTargets {
    /// 建参数 / 测光 / 单份共享状态 / 帧槽回读镜像缓冲、两套布局与描述符集。
    ///
    /// # Errors
    /// 布局、池、缓冲或描述符写失败。
    pub(crate) fn new(ctx: &Context) -> Result<Self> {
        let slots = MAX_FRAMES_IN_FLIGHT;
        let sharing = ctx.sharing_families();
        let mut neutral = GpuBuffer::create_with_families(
            &ctx.device,
            ctx.memory_contract(),
            EXPOSURE_STATE_BYTES,
            BufferRole::Storage,
            &sharing,
        )?;
        neutral.write(0, &neutral_state_bytes())?;
        let params = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            u64::from(EXPOSURE_PARAMS_SIZE),
            BufferRole::FrameUniform,
            &sharing,
        )?;
        let measures = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            EXPOSURE_MEASURE_BYTES,
            BufferRole::DeviceStorage,
            &sharing,
        )?;
        let state_gpu = GpuBuffer::create_with_families(
            &ctx.device,
            ctx.memory_contract(),
            EXPOSURE_STATE_BYTES,
            BufferRole::DeviceStorage,
            &sharing,
        )?;
        let mut state_readbacks = FrameRings::with_families(
            &ctx.device,
            ctx.memory_contract(),
            EXPOSURE_STATE_BYTES,
            BufferRole::Readback,
            &sharing,
        )?;
        for rb in state_readbacks.iter_mut() {
            rb.write(0, &[0u8; EXPOSURE_STATE_BYTES as usize])?;
        }
        let mut this = Self {
            device: ctx.device.clone(),
            params_layout: vk::DescriptorSetLayout::null(),
            state_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            params,
            measures,
            state_gpu,
            state_readbacks,
            sets: Vec::new(),
            state_sets: Vec::new(),
            neutral,
            neutral_set: vk::DescriptorSet::null(),
            bound_hdr: vec![vk::ImageView::null(); slots],
            last_submitted_slot: None,
            reset_pending: true,
        };
        this.params_layout = EXPOSURE_SET_DESC.create(&ctx.device)?;
        this.state_layout = EXPOSURE_STATE_SET_DESC.create(&ctx.device)?;
        let (pool, mut all_sets) = unsafe {
            allocate_descriptor_sets_with_pool(
                &ctx.device,
                &[
                    (&EXPOSURE_SET_DESC, this.params_layout, slots as u32),
                    (
                        &EXPOSURE_STATE_SET_DESC,
                        this.state_layout,
                        slots as u32 + 1,
                    ),
                ],
            )
        }?;
        this.pool = pool;
        let mut state_sets = all_sets.split_off(slots);
        this.sets = all_sets;
        this.neutral_set = state_sets
            .pop()
            .ok_or_else(|| VulkanError::Init("曝光中性状态描述符集分配为空".into()))?;
        this.state_sets = state_sets;
        for slot in 0..slots {
            let mut state_writer =
                DescriptorWriter::new(&EXPOSURE_STATE_SET_DESC, this.state_sets[slot]);
            state_writer.buffer(0, this.state_gpu.buffer(), 0, vk::WHOLE_SIZE);
            state_writer.submit(&ctx.device)?;
        }
        let mut neutral_writer = DescriptorWriter::new(&EXPOSURE_STATE_SET_DESC, this.neutral_set);
        neutral_writer.buffer(0, this.neutral.buffer(), 0, vk::WHOLE_SIZE);
        neutral_writer.submit(&ctx.device)?;
        Ok(this)
    }

    /// 失效已缓存的 HDR 视图绑定，确保窗口尺寸重建后按新视图重写描述符集。
    pub(crate) fn invalidate_bindings(&mut self) {
        self.bound_hdr.fill(vk::ImageView::null());
    }

    /// 把该帧槽的 HDR 视图写进测光描述符集（视图变了才重写）。
    pub(crate) fn bind_hdr(
        &mut self,
        ctx: &Context,
        slot: usize,
        view: vk::ImageView,
    ) -> Result<()> {
        if slot >= self.sets.len() {
            return Err(VulkanError::Contract(format!("曝光描述符集槽 {slot} 越界")));
        }
        if self.bound_hdr[slot] == view {
            return Ok(());
        }
        let mut writer = DescriptorWriter::new(&EXPOSURE_SET_DESC, self.sets[slot]);
        writer
            .buffer(0, self.params.raw(slot), 0, u64::from(EXPOSURE_PARAMS_SIZE))
            .image(1, view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .buffer(2, self.measures.raw(slot), 0, vk::WHOLE_SIZE)
            .buffer(3, self.state_gpu.buffer(), 0, vk::WHOLE_SIZE);
        writer.submit(&ctx.device)?;
        self.bound_hdr[slot] = view;
        Ok(())
    }

    pub(crate) fn write_params(&mut self, slot: usize, data: &ExposureParamsData) -> Result<()> {
        self.params
            .slot_mut(slot)
            .write(0, &pack_exposure_params(data))
    }

    /// 标记在下次曝光提交前通过 GPU `cmd_fill_buffer` 清零共享适应状态，令新场景首帧直接瞬时对齐亮度。
    pub(crate) fn reset_history(&mut self) {
        self.reset_pending = true;
        self.last_submitted_slot = None;
    }

    #[must_use]
    pub(crate) fn is_reset_pending(&self) -> bool {
        self.reset_pending
    }

    #[must_use]
    pub(crate) fn neutral_state_set(&self) -> DescSet {
        DescSet::new(&EXPOSURE_STATE_SET_DESC, self.neutral_set)
    }

    #[must_use]
    pub(crate) fn state_buffer(&self) -> BufferHandle {
        self.state_gpu.buffer()
    }

    #[must_use]
    pub(crate) fn readback_buffer(&self, slot: usize) -> BufferHandle {
        self.state_readbacks.raw(slot)
    }

    pub(crate) fn mark_submitted(&mut self, slot: usize) {
        self.reset_pending = false;
        self.last_submitted_slot = Some(slot);
    }

    #[must_use]
    pub(crate) fn last_submitted_slot(&self) -> Option<usize> {
        self.last_submitted_slot
    }

    /// 读某帧槽的只读镜像适应状态（调用方须先等该槽 fence 完成）。
    pub(crate) fn read_state(&self, slot: usize) -> Result<[f32; 4]> {
        let mut raw = [0u8; EXPOSURE_STATE_BYTES as usize];
        self.state_readbacks.slot(slot).read(0, &mut raw)?;
        Ok([
            f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
            f32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
            f32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
            f32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
        ])
    }

    #[must_use]
    pub(crate) fn set(&self, slot: usize) -> DescSet {
        DescSet::new(&EXPOSURE_SET_DESC, self.sets[slot])
    }

    #[must_use]
    pub(crate) fn state_set(&self, slot: usize) -> DescSet {
        DescSet::new(&EXPOSURE_STATE_SET_DESC, self.state_sets[slot])
    }

    #[must_use]
    pub(crate) fn layouts(&self) -> [SetLayout; 2] {
        [
            SetLayout::new(&EXPOSURE_SET_DESC, self.params_layout),
            SetLayout::new(&EXPOSURE_STATE_SET_DESC, self.state_layout),
        ]
    }
}
