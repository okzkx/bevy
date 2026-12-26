//! compute 录制：可拷贝的管线句柄（绑定、push、一维 dispatch）和 dispatch 后的交接屏障。
//! 各 pass 只保留 push 打包与选哪种交接屏障。

use ash::{vk, Device};

use crate::core::binding::set_layout::{assert_set_sequence, DescSet, SetLayoutDesc};
use crate::core::device::barrier::MemoryBarrierDesc;

use super::graphics::bind_descriptor_sets_zero_alloc;

/// GPU-driven Indirect Dispatch 的参数缓冲切片（`buffer` + 字节偏移 `offset`）。
#[derive(Clone, Copy, Debug)]
pub struct IndirectSlice {
    pub buffer: vk::Buffer,
    pub offset: u64,
}

impl IndirectSlice {
    #[must_use]
    pub const fn new(buffer: vk::Buffer, offset: u64) -> Self {
        Self { buffer, offset }
    }
}

/// compute 管线的录制句柄（Copy）：Draw 输入束带它进录制层，录制不需要
/// 持有方 Resource。
#[derive(Clone, Copy)]
pub struct ComputeHandles {
    pub pipeline: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    /// 预期的 set 声明序列（建管线时从配方抄入；绑定序校验用）。
    pub sets: &'static [&'static SetLayoutDesc],
}

/// dispatch 后的交接屏障形状：src 恒为 COMPUTE_SHADER + SHADER_WRITE 的全局
/// 内存屏障，变体只决定下游消费者（dst stage + dst access）。
#[derive(Clone, Copy)]
pub enum Handoff {
    /// 后续 compute 读写。
    ComputeReadWrite,
    /// 后续 compute 读写或 indirect dispatch 读参数缓冲。
    ComputeIndirectReadWrite,
    /// 后续 compute 读。
    ComputeRead,
    /// 后续 compute 读或透明 FS 读。
    ComputeFragmentRead,
    /// `cmd_draw_indexed_indirect` 读命令环（DRAW_INDIRECT + INDIRECT_COMMAND_READ）。
    IndirectCommandRead,
    /// 主机回读拷贝（`vkCmdCopyBuffer`：`TRANSFER + TRANSFER_READ`）。
    TransferRead,
}

impl Handoff {
    /// dispatch 写 → 下游消费的全局内存屏障。src 恒为 COMPUTE_SHADER + SHADER_WRITE，
    /// 变体只定下游消费侧（dst stage + dst access）。
    pub fn barrier(self) -> MemoryBarrierDesc {
        let (dst_stage, dst_access) = self.dst();
        MemoryBarrierDesc {
            src_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
            src_access: vk::AccessFlags::SHADER_WRITE,
            dst_stage,
            dst_access,
        }
    }

    fn dst(self) -> (vk::PipelineStageFlags, vk::AccessFlags) {
        use vk::{AccessFlags as A, PipelineStageFlags as S};
        match self {
            Self::ComputeReadWrite => (S::COMPUTE_SHADER, A::SHADER_READ | A::SHADER_WRITE),
            Self::ComputeIndirectReadWrite => (
                S::COMPUTE_SHADER | S::DRAW_INDIRECT,
                A::SHADER_READ | A::SHADER_WRITE | A::INDIRECT_COMMAND_READ,
            ),
            Self::ComputeRead => (S::COMPUTE_SHADER, A::SHADER_READ),
            Self::ComputeFragmentRead => (S::COMPUTE_SHADER | S::FRAGMENT_SHADER, A::SHADER_READ),
            Self::IndirectCommandRead => (S::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ),
            Self::TransferRead => (S::TRANSFER, A::TRANSFER_READ),
        }
    }
}

impl ComputeHandles {
    /// 绑 compute 管线 + 从 set 0 起连续绑 `sets`（绑定序过配方校验，热路径零堆分配）。
    ///
    /// # Safety
    /// `cb` 须处于录制态，本管线句柄与全部 `sets` 须有效且存活至命令执行结束。
    pub unsafe fn bind(&self, device: &Device, cb: vk::CommandBuffer, sets: &[DescSet]) {
        assert_set_sequence(self.sets, sets);
        unsafe {
            device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            bind_descriptor_sets_zero_alloc(
                device,
                cb,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                sets,
            );
        }
    }

    /// push（`push` 为空 = 管线无 push range，跳过）→ 一维 dispatch → 交接屏障。
    ///
    /// # Safety
    /// 同 [`Self::bind`]，且已绑定本管线及配套描述符集、`push` 尺寸满足布局声明。
    pub unsafe fn dispatch(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        push: &[u8],
        groups: u32,
        handoff: Handoff,
    ) {
        unsafe { self.dispatch_grid(device, cb, push, (groups, 1), handoff) };
    }

    /// 二维 dispatch（屏幕网格类 pass：`(x, y)` 两组数，z 恒 1）→ 交接屏障。
    ///
    /// # Safety
    /// 同 [`Self::dispatch`]。
    pub unsafe fn dispatch_grid(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        push: &[u8],
        groups: (u32, u32),
        handoff: Handoff,
    ) {
        unsafe {
            if !push.is_empty() {
                device.cmd_push_constants(cb, self.layout, vk::ShaderStageFlags::COMPUTE, 0, push);
            }
            device.cmd_dispatch(cb, groups.0, groups.1, 1);
            handoff.barrier().record(device, cb);
        }
    }

    /// 绑定 + push + 一维 dispatch，但不追加交接屏障（由紧随其后的合并屏障或帧末 fence 兜底）。
    ///
    /// # Safety
    /// 同 [`Self::bind`]，且 `push` 尺寸满足布局声明。
    pub unsafe fn record_no_barrier(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        sets: &[DescSet],
        push: &[u8],
        groups: u32,
    ) {
        unsafe {
            self.bind(device, cb, sets);
            if !push.is_empty() {
                device.cmd_push_constants(cb, self.layout, vk::ShaderStageFlags::COMPUTE, 0, push);
            }
            device.cmd_dispatch(cb, groups, 1, 1);
        }
    }

    /// 单次 dispatch 的完整录制：[`Self::bind`] + [`Self::dispatch`]。
    ///
    /// # Safety
    /// 同 [`Self::bind`]，且 `push` 尺寸满足布局声明。
    pub unsafe fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        sets: &[DescSet],
        push: &[u8],
        groups: u32,
        handoff: Handoff,
    ) {
        unsafe {
            self.bind(device, cb, sets);
            self.dispatch(device, cb, push, groups, handoff);
        }
    }

    /// 二维网格版本的完整录制：[`Self::bind`] + [`Self::dispatch_grid`]。
    ///
    /// # Safety
    /// 同 [`Self::bind`]，且 `push` 尺寸满足布局声明。
    pub unsafe fn record_grid(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        sets: &[DescSet],
        push: &[u8],
        groups: (u32, u32),
        handoff: Handoff,
    ) {
        unsafe {
            self.bind(device, cb, sets);
            self.dispatch_grid(device, cb, push, groups, handoff);
        }
    }

    /// push（可空）→ `vkCmdDispatchIndirect` → 交接屏障。
    ///
    /// # Safety
    /// 同 [`Self::dispatch`]，且 `indirect.buffer` 具备 `INDIRECT_BUFFER` 用途、偏移 4B 对齐并在界内。
    pub unsafe fn dispatch_indirect(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        push: &[u8],
        indirect: IndirectSlice,
        handoff: Handoff,
    ) {
        unsafe {
            if !push.is_empty() {
                device.cmd_push_constants(cb, self.layout, vk::ShaderStageFlags::COMPUTE, 0, push);
            }
            device.cmd_dispatch_indirect(cb, indirect.buffer, indirect.offset);
            handoff.barrier().record(device, cb);
        }
    }

    /// GPU-driven Indirect Dispatch 的完整录制：[`Self::bind`] + [`Self::dispatch_indirect`]。
    ///
    /// # Safety
    /// 同 [`Self::bind`] 与 [`Self::dispatch_indirect`]。
    pub unsafe fn record_indirect(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        sets: &[DescSet],
        push: &[u8],
        indirect: IndirectSlice,
        handoff: Handoff,
    ) {
        unsafe {
            self.bind(device, cb, sets);
            self.dispatch_indirect(device, cb, push, indirect, handoff);
        }
    }
}
