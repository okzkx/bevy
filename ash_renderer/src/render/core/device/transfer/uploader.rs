//! 合批提交设备传输，并用 timeline 票据跟踪完成状态。

use std::slice;

use ash::{vk, Device};
use bevy::log::debug;

use crate::common::error::{Result, VulkanError};
use crate::render::core::device::buffer::{BufferRole, GpuBuffer, MemoryContract};
use crate::render::core::device::context::Context;

use super::batch::{Ticket, UploadBatch};
use super::image_upload;

/// `Uploader::new` 中途失败时的局部回滚护栏：任一步返回 Err，析构自动销毁已建句柄。
struct UploaderInitGuard<'a> {
    device: &'a Device,
    command_pool: vk::CommandPool,
    blit_pool: vk::CommandPool,
    ticket_semaphore: vk::Semaphore,
}

impl Drop for UploaderInitGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            if self.ticket_semaphore != vk::Semaphore::null() {
                self.device.destroy_semaphore(self.ticket_semaphore, None);
            }
            if self.blit_pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.blit_pool, None);
            }
            if self.command_pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.command_pool, None);
            }
        }
    }
}

/// staging buffer、命令缓冲及该槽最后一次提交的票据。
struct RingSlot {
    staging: Option<GpuBuffer>,
    command_buffer: vk::CommandBuffer,
    /// 与本 transfer 槽配对、供 graphics 队列生成 mip 的命令缓冲。
    blit_command_buffer: vk::CommandBuffer,
    in_flight: Option<Ticket>,
}

/// 持有 transfer 和 graphics 队列、命令池、staging 槽及完成信号量。
#[derive(bevy::prelude::Resource)]
pub struct Uploader {
    pub(super) device: Device,
    queue_family: u32,
    queue: vk::Queue,
    command_pool: vk::CommandPool,
    /// mip blit 在 graphics 队列录制；续批等待 transfer 票据，完成后发最终票据。
    pub(super) graphics_queue: vk::Queue,
    blit_pool: vk::CommandPool,
    slots: Vec<RingSlot>,
    cursor: usize,
    /// 保存已完成票据的时间线信号量。
    pub(super) ticket_semaphore: vk::Semaphore,
    /// 下一个要 signal 的票据；0 保留给空批次。
    next_ticket: Ticket,
    /// 最近一次 mip 续批在 graphics 队列发布的票据（0 = 没有）。后续 transfer 提交
    /// 须等它：两条队列上的 signal 不按提交顺序结算，不等就可能先 signal 更大的值。
    chain_ticket: Ticket,
    /// 每个槽位的 staging 初始容量，空间不足时再扩容。
    staging_capacity: u64,
    /// 扩容 staging 槽时使用的设备内存属性。
    contract: MemoryContract,
    /// staging 槽位等票复用次数（供上传链汇总日志）。
    staging_reuse_count: u64,
    /// staging 槽位扩容次数（供上传链汇总日志）。
    staging_grow_count: u64,
}

fn validate_uploader_slots(slots: usize) -> Result<u32> {
    if slots == 0 {
        return Err(VulkanError::Init("Uploader 槽数不得为 0".into()));
    }
    u32::try_from(slots).map_err(|_| VulkanError::Init(format!("Uploader 槽数 {slots} 超出 u32 上界")))
}

impl Uploader {
    /// 创建两类队列的命令池和缓冲、时间线信号量；staging 按需分配。
    /// 任一步失败由局部 RAII 护栏自动销毁已建句柄，零泄漏。
    ///
    /// # Errors
    /// 槽数非法，或命令池、命令缓冲、信号量创建失败。
    pub fn new(ctx: &Context, staging_capacity: u64, slots: usize) -> Result<Self> {
        let slot_count = validate_uploader_slots(slots)?;
        let device = &ctx.device;
        let mut guard = UploaderInitGuard {
            device,
            command_pool: vk::CommandPool::null(),
            blit_pool: vk::CommandPool::null(),
            ticket_semaphore: vk::Semaphore::null(),
        };
        guard.command_pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    // 命令缓冲会逐个重录，因此使用 RESET_COMMAND_BUFFER。
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                    .queue_family_index(ctx.transfer_queue_family_index),
                None,
            )
        }?;
        // mip blit 在 graphics 队列提交，使用 graphics 队列族的命令池。
        guard.blit_pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                    .queue_family_index(ctx.queue_family_index),
                None,
            )
        }?;
        let command_buffers = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(guard.command_pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(slot_count),
            )
        }?;
        let blit_command_buffers = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(guard.blit_pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(slot_count),
            )
        }?;
        // Timeline semaphore 功能在创建设备时启用。
        let mut timeline = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(0);
        let semaphore_info = vk::SemaphoreCreateInfo::default().push_next(&mut timeline);
        guard.ticket_semaphore = unsafe { device.create_semaphore(&semaphore_info, None) }?;

        // 全部创建成功后转移所有权，护栏置 null 变空操作。
        let command_pool = std::mem::replace(&mut guard.command_pool, vk::CommandPool::null());
        let blit_pool = std::mem::replace(&mut guard.blit_pool, vk::CommandPool::null());
        let ticket_semaphore =
            std::mem::replace(&mut guard.ticket_semaphore, vk::Semaphore::null());
        Ok(Self {
            device: device.clone(),
            queue_family: ctx.transfer_queue_family_index,
            queue: ctx.transfer_queue,
            command_pool,
            slots: command_buffers
                .iter()
                .zip(blit_command_buffers)
                .map(|(&command_buffer, blit_command_buffer)| RingSlot {
                    staging: None,
                    command_buffer,
                    blit_command_buffer,
                    in_flight: None,
                })
                .collect(),
            cursor: 0,
            graphics_queue: ctx.queue,
            blit_pool,
            ticket_semaphore,
            next_ticket: 1,
            chain_ticket: 0,
            staging_capacity,
            contract: ctx.memory_contract().clone(),
            staging_reuse_count: 0,
            staging_grow_count: 0,
        })
    }

    /// 已发出的最高票据。
    #[must_use]
    pub fn last_issued_ticket(&self) -> Ticket {
        self.next_ticket - 1
    }

    /// staging 槽位累计 `(复用次数, 扩容次数)`（供上传链汇总日志读取）。
    #[must_use]
    pub fn staging_stats(&self) -> (u64, u64) {
        (self.staging_reuse_count, self.staging_grow_count)
    }

    /// 传输队列族索引。
    #[must_use]
    pub fn queue_family(&self) -> u32 {
        self.queue_family
    }

    /// GPU 已完成的最高票据。
    ///
    /// # Errors
    /// `vkGetSemaphoreCounterValue` 失败(设备丢失等)。
    pub fn completed_ticket(&self) -> Result<Ticket> {
        unsafe {
            self.device
                .get_semaphore_counter_value(self.ticket_semaphore)
        }
        .map_err(VulkanError::from)
    }

    /// 图形提交等待上传完成时使用的信号量。
    #[must_use]
    pub fn ticket_semaphore(&self) -> vk::Semaphore {
        self.ticket_semaphore
    }

    /// 等待指定票据及此前提交的传输完成。
    ///
    /// # Errors
    /// 等待超过 5 秒或 Vulkan 调用失败。
    pub fn wait_until(&self, ticket: Ticket) -> Result<()> {
        if self.completed_ticket()? >= ticket {
            return Ok(());
        }
        let values = [ticket];
        let wait = vk::SemaphoreWaitInfo::default()
            .semaphores(slice::from_ref(&self.ticket_semaphore))
            .values(&values);
        unsafe { self.device.wait_semaphores(&wait, 5_000_000_000)? };
        Ok(())
    }

    /// 等待所有已发出票据完成。
    ///
    /// # Errors
    /// 同 [`Self::wait_until`]。
    pub fn wait_all_uploads(&self) -> Result<()> {
        self.wait_until(self.last_issued_ticket())
    }

    /// 提交一批传输，非空批次返回完成票据。
    ///
    /// # Errors
    /// staging 扩容或写入、命令录制或队列提交失败。
    pub fn submit_batch(&mut self, batch: UploadBatch) -> Result<Option<Ticket>> {
        let staging_len = batch.staging.len() as u64;
        // 只含 buffer release 的批次也要提交（所有权转移本身就是工作）；image_releases
        // 只对同批 image_uploads 里的图像生效，单独出现录不出任何命令，不计入。
        if staging_len == 0
            && batch.uploads.is_empty()
            && batch.device_copies.is_empty()
            && batch.image_uploads.is_empty()
            && batch.releases.is_empty()
        {
            return Ok(None);
        }
        let index = self.cursor;
        self.cursor = (self.cursor + 1) % self.slots.len();
        let pending = self.slots[index].in_flight;
        let completed = self.completed_ticket()?;
        if let Some(p) = pending.filter(|p| completed < *p) {
            self.wait_until(p)?;
            self.staging_reuse_count += 1;
            debug!("staging 槽位 {index} 复用:等上批票据 {p} 完成后重录(按完成票据复用)");
        }
        let need_new = self.slots[index]
            .staging
            .as_ref()
            .is_none_or(|s| s.allocation_size() < staging_len);
        if need_new {
            let grown = GpuBuffer::create(
                &self.device,
                &self.contract,
                staging_len.max(self.staging_capacity),
                BufferRole::Staging,
            )?;
            self.staging_grow_count += 1;
            debug!(
                "staging 槽位 {index} 扩到 {}B(请求 {staging_len}B,上批票据已完成)",
                grown.allocation_size()
            );
            self.slots[index].staging = Some(grown);
        }
        let ticket = self.next_ticket;
        // 上一次续批还没完成就等它，保证票据按值单调兑现（已完成则不挂等待）。
        let chain_wait = (self.chain_ticket > completed).then_some(self.chain_ticket);
        let queue = self.queue;
        let queue_family = self.queue_family;
        let semaphore = self.ticket_semaphore;
        let device = &self.device;
        let slot = &mut self.slots[index];
        // 先写入 staging，再录制读取该映射内存的拷贝。
        let staging_buffer = slot.staging.as_mut().ok_or_else(|| {
            VulkanError::Contract("内部矛盾:扩容判定后 staging 槽位仍缺席".into())
        })?;
        staging_buffer.write(0, &batch.staging)?;
        unsafe {
            device
                .reset_command_buffer(slot.command_buffer, vk::CommandBufferResetFlags::empty())?;
            device.begin_command_buffer(
                slot.command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            for region in &batch.uploads {
                // 调用方保证偏移与长度按 4 字节对齐，且缓冲区具备传输用途。
                device.cmd_copy_buffer(
                    slot.command_buffer,
                    staging_buffer.buffer().raw(),
                    region.dst,
                    &[vk::BufferCopy {
                        src_offset: region.src_offset,
                        dst_offset: region.dst_offset,
                        size: region.size,
                    }],
                );
            }
            if !batch.image_uploads.is_empty() {
                image_upload::record_image_uploads(
                    device,
                    slot.command_buffer,
                    queue_family,
                    staging_buffer.buffer().raw(),
                    &batch,
                );
            }
            if !batch.device_copies.is_empty() {
                // 屏障覆盖本批 transfer 写入；后续 transfer 读取在此建立可见性。
                for buffer in distinct(batch.device_copies.iter().map(|r| r.src)) {
                    let hazard = vk::BufferMemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .buffer(buffer)
                        .size(vk::WHOLE_SIZE);
                    device.cmd_pipeline_barrier(
                        slot.command_buffer,
                        vk::PipelineStageFlags::TRANSFER,
                        vk::PipelineStageFlags::TRANSFER,
                        vk::DependencyFlags::empty(),
                        &[],
                        &[hazard],
                        &[],
                    );
                }
                for region in &batch.device_copies {
                    device.cmd_copy_buffer(
                        slot.command_buffer,
                        region.src,
                        region.dst,
                        &[vk::BufferCopy {
                            src_offset: region.src_offset,
                            dst_offset: region.dst_offset,
                            size: region.size,
                        }],
                    );
                }
            }
            for release in &batch.releases {
                // release 交出 transfer 写入；目标队列的 acquire 负责后续访问。
                let owned = vk::BufferMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .src_queue_family_index(queue_family)
                    .dst_queue_family_index(release.to_family)
                    .buffer(release.buffer)
                    .size(vk::WHOLE_SIZE);
                device.cmd_pipeline_barrier(
                    slot.command_buffer,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[owned],
                    &[],
                );
            }
            device.end_command_buffer(slot.command_buffer)?;

            // signal/wait 票据数须与各自信号量数一致；无续批要等时 wait 两组都为空。
            let waits: &[vk::Semaphore] = if chain_wait.is_some() {
                slice::from_ref(&semaphore)
            } else {
                &[]
            };
            let wait_values: Vec<Ticket> = chain_wait.into_iter().collect();
            let wait_stages: &[vk::PipelineStageFlags] = if chain_wait.is_some() {
                &[vk::PipelineStageFlags::TRANSFER]
            } else {
                &[]
            };
            let mut timeline_submit = vk::TimelineSemaphoreSubmitInfo::default()
                .wait_semaphore_values(&wait_values)
                .signal_semaphore_values(slice::from_ref(&ticket));
            let cbs = slice::from_ref(&slot.command_buffer);
            let signals = slice::from_ref(&semaphore);
            device.queue_submit(
                queue,
                &[vk::SubmitInfo::default()
                    .wait_semaphores(waits)
                    .wait_dst_stage_mask(wait_stages)
                    .command_buffers(cbs)
                    .signal_semaphores(signals)
                    .push_next(&mut timeline_submit)],
                vk::Fence::null(),
            )?;
        }
        // transfer 提交成功后才发布票据。
        slot.in_flight = Some(ticket);
        self.next_ticket += 1;
        // 多级图像由续批等待该票据，生成完整 mip 链后再发布新票据。
        let chained = image_upload::chained_images(&batch.image_uploads);
        if chained.is_empty() {
            return Ok(Some(ticket));
        }
        let blit_cb = self.slots[index].blit_command_buffer;
        // 坑：transfer 批已提交并在飞，这里的失败不能直接上报——调用方把 Err 当
        // "本批未提交"，会立刻 Drop 本批目标图像/staging，在飞拷贝会写已销毁的
        // 对象。先把票据等落地再报错（设备丢失时等失败，原样上报即可）。
        if let Err(err) = image_upload::record_blit_continuation(self, blit_cb, ticket, &chained) {
            self.wait_until(ticket)?;
            return Err(err);
        }
        let published = ticket + 1;
        self.slots[index].in_flight = Some(published);
        self.next_ticket = published + 1;
        self.chain_ticket = published;
        debug!("mip 生成续批:graphics 队列 blit {} 张(transfer 票据 #{ticket} → 发布票据 #{published})", chained.len());
        Ok(Some(published))
    }
}

/// 按首次出现顺序去重（本批的源 buffer、目标图像）。
pub(super) fn distinct<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = Vec::new();
    for item in items {
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    seen
}

impl Drop for Uploader {
    fn drop(&mut self) {
        // 不等 GPU：退出路径先等设备空闲再拆。
        unsafe {
            self.device.destroy_semaphore(self.ticket_semaphore, None);
            self.device.destroy_command_pool(self.command_pool, None);
            self.device.destroy_command_pool(self.blit_pool, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::validate_uploader_slots;

    #[test]
    fn uploader_rejects_zero_slots() {
        assert!(validate_uploader_slots(0).is_err());
        assert_eq!(validate_uploader_slots(2).unwrap(), 2);
    }
}
