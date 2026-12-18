//! 光源常驻存储：局部光源（点光 `LIGHT_TYPE_POINT` + 聚光 `LIGHT_TYPE_SPOT`）的常驻
//! storage buffer，按槽位增量更新，脏行按帧槽位图 `u8` 逐槽独立跟踪。
//!
//! - **按帧槽位图 + fence 保护**：存储本体 `HOST_VISIBLE × MAX_FRAMES_IN_FLIGHT`，脏行在
//!   `wait_for_slot` 之后才写。每条脏行持有位图 `dirty_mask: u8`（bit `f` = 帧槽 `f` 尚未写入），
//!   同槽连续两次 flush 不误消另一帧槽的待写位；写失败时位图原样保留（原子提交）。
//! - **方向光不进存储**：方向光走 set1 UBO；本表承载全部局部点光与聚光灯。

use bevy::log::info;

use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::device::buffer::{BufferHandle, BufferRole, FrameRings, MemoryContract};
use ash_render_core::core::device::context::MAX_FRAMES_IN_FLIGHT;
use ash_render_core::core::device::slot_allocator::SlotAllocator;
use ash_render_core::resident::tables::light_record::{
    LightRecord, LIGHT_RECORD_SIZE, LIGHT_STORE_CAPACITY,
};

/// 全部在飞帧槽均待写的初始位图（`MAX_FRAMES_IN_FLIGHT = 2` → `0b11`）。
const ALL_FRAME_SLOTS_MASK: u8 = (1u8 << MAX_FRAMES_IN_FLIGHT) - 1;

/// 光源常驻表：按帧槽各一份的 storage buffer + 槽位与按槽位图脏行账。
pub struct LightStore {
    rings: FrameRings,
    ledger: LightLedger,
}

impl LightStore {
    /// 每帧槽建一份 HOST_VISIBLE storage buffer。失败时已建的 buffer 随局部变量 Drop。
    ///
    /// # Errors
    /// buffer 创建/内存分配失败。
    pub fn new(
        ctx: &ash_render_core::core::device::context::Context,
        contract: &MemoryContract,
    ) -> Result<Self> {
        let bytes = u64::from(LIGHT_STORE_CAPACITY) * LIGHT_RECORD_SIZE;
        let rings = FrameRings::new(&ctx.device, contract, bytes, BufferRole::Storage)?;
        info!(
            "光源常驻存储就绪:{LIGHT_STORE_CAPACITY} 槽 ×{LIGHT_RECORD_SIZE}B ×{MAX_FRAMES_IN_FLIGHT} 帧槽\
             (HOST_VISIBLE,点光+聚光,按帧槽位图增量重写)"
        );
        Ok(Self {
            rings,
            ledger: LightLedger::new(),
        })
    }

    pub fn spawn(&mut self, record: LightRecord) -> Result<u32> {
        self.ledger.spawn(record)
    }

    pub fn update(&mut self, slot: u32, record: LightRecord) -> Result<()> {
        self.ledger.update(slot, record)
    }

    pub fn remove(&mut self, slot: u32) -> Result<()> {
        self.ledger.remove(slot)
    }

    #[must_use]
    pub fn light_count(&self) -> u32 {
        self.ledger.slots.high_water()
    }

    #[must_use]
    pub(crate) fn ring_buffer(&self, slot: usize) -> BufferHandle {
        self.rings.raw(slot)
    }

    #[must_use]
    pub fn record(&self, slot: u32) -> Option<LightRecord> {
        self.ledger.records.get(slot as usize).copied().flatten()
    }

    #[must_use]
    pub fn active_slots(&self) -> Vec<u32> {
        (0u32..)
            .zip(&self.ledger.records)
            .filter(|(_, e)| e.is_some())
            .map(|(i, _)| i)
            .collect()
    }

    #[must_use]
    pub fn dirty_count(&self) -> usize {
        self.ledger.dirty.len()
    }

    #[must_use]
    pub fn dirty_writes_total(&self) -> u64 {
        self.ledger.dirty_writes_total
    }

    /// 把对第 `frame` 帧槽仍为脏的行写进对应环（须在 `wait_for_slot` 之后调用）。
    ///
    /// # Errors
    /// 帧槽越界或 buffer 写入失败（失败时位图原样保留，下帧重试）。
    pub fn write_dirty(&mut self, frame: usize) -> Result<()> {
        if frame >= MAX_FRAMES_IN_FLIGHT {
            return Err(VulkanError::Contract(format!(
                "LightStore::write_dirty 帧槽 {frame} 越界（MAX_FRAMES_IN_FLIGHT={MAX_FRAMES_IN_FLIGHT}）"
            )));
        }
        let ring = self.rings.slot_mut(frame);
        self.ledger
            .flush_dirty(frame, |offset, bytes| ring.write(offset, bytes))
            .map(|_| ())
    }
}

/// 槽位镜像 + 按帧槽位图脏行账（纯 CPU，单测直接覆盖）。
struct LightLedger {
    records: Vec<Option<LightRecord>>,
    slots: SlotAllocator,
    /// `(槽号, 待写帧槽位图)`：bit `f` 置位表示第 `f` 帧槽尚未落盘，全部帧槽清零后出账。
    dirty: Vec<(u32, u8)>,
    dirty_writes_total: u64,
}

impl LightLedger {
    fn new() -> Self {
        Self {
            records: Vec::new(),
            slots: SlotAllocator::new(LIGHT_STORE_CAPACITY),
            dirty: Vec::new(),
            dirty_writes_total: 0,
        }
    }

    fn spawn(&mut self, record: LightRecord) -> Result<u32> {
        let slot = self.slots.alloc().ok_or_else(|| {
            VulkanError::Capacity(format!(
                "光源存储容量耗尽:{LIGHT_STORE_CAPACITY} 槽——显式报错,不静默截断"
            ))
        })?;
        self.records.resize(self.slots.high_water() as usize, None);
        self.records[slot as usize] = Some(record);
        self.mark_dirty(slot);
        Ok(slot)
    }

    fn update(&mut self, slot: u32, record: LightRecord) -> Result<()> {
        let entry = self
            .records
            .get_mut(slot as usize)
            .and_then(|e| e.as_mut())
            .ok_or_else(|| {
                VulkanError::Contract(format!("光源槽 {slot} 不在场——更新须指向已 spawn 的槽"))
            })?;
        *entry = record;
        self.mark_dirty(slot);
        Ok(())
    }

    fn remove(&mut self, slot: u32) -> Result<()> {
        match self.records.get_mut(slot as usize) {
            Some(entry @ Some(_)) => *entry = None,
            _ => {
                return Err(VulkanError::Contract(format!(
                    "光源槽 {slot} 不在场——remove 须指向已 spawn 的槽"
                )));
            }
        }
        self.slots.release(slot);
        self.mark_dirty(slot);
        Ok(())
    }

    fn mark_dirty(&mut self, slot: u32) {
        match self.dirty.iter_mut().find(|(s, _)| *s == slot) {
            Some((_, mask)) => *mask = ALL_FRAME_SLOTS_MASK,
            None => self.dirty.push((slot, ALL_FRAME_SLOTS_MASK)),
        }
    }

    /// 原子刷新第 `frame` 帧槽的待写行：全部写入成功后才清除本槽对应 bit；任一条写入失败
    /// 则保留全部位图，避免部分成功导致某槽永久失步。返回本次写入行数。
    fn flush_dirty(
        &mut self,
        frame: usize,
        mut write: impl FnMut(u64, &[u8]) -> Result<()>,
    ) -> Result<usize> {
        if frame >= MAX_FRAMES_IN_FLIGHT {
            return Err(VulkanError::Contract(format!(
                "LightLedger::flush_dirty 帧槽 {frame} 越界"
            )));
        }
        let bit = 1u8 << frame;
        let mut to_write = Vec::new();
        for &(slot, mask) in &self.dirty {
            if (mask & bit) != 0 {
                let bytes = self.records[slot as usize]
                    .unwrap_or(LightRecord::DEAD)
                    .pack();
                to_write.push((u64::from(slot) * LIGHT_RECORD_SIZE, bytes));
            }
        }
        if to_write.is_empty() {
            return Ok(0);
        }
        for (offset, bytes) in &to_write {
            write(*offset, bytes)?;
        }
        for (_, mask) in &mut self.dirty {
            *mask &= !bit;
        }
        self.dirty.retain(|(_, mask)| *mask != 0);
        self.dirty_writes_total += to_write.len() as u64;
        Ok(to_write.len())
    }
}

#[cfg(test)]
mod tests {
    use super::{LightLedger, LightRecord, ALL_FRAME_SLOTS_MASK, LIGHT_RECORD_SIZE};
    use ash_render_core::error::VulkanError;
    use ash_render_core::resident::tables::light_record::SpotLightDesc;

    fn tick(ledger: &mut LightLedger, frame: usize) -> usize {
        ledger.flush_dirty(frame, |_, _| Ok(())).unwrap()
    }

    #[test]
    fn dirty_ledger_uses_frame_bitmask_across_duplicate_and_skipped_frames() {
        let mut ledger = LightLedger::new();
        let slot = ledger
            .spawn(LightRecord::point(
                [1.0, 2.0, 3.0],
                10.0,
                [1.0, 0.9, 0.8],
                5.0,
                false,
            ))
            .unwrap();
        assert_eq!(slot, 0);
        assert_eq!(ledger.dirty.len(), 1);
        assert_eq!(tick(&mut ledger, 0), 1);
        assert_eq!(tick(&mut ledger, 0), 0);
        assert_eq!(ledger.dirty.len(), 1, "槽 1 尚未写入，脏行必须仍在");
        assert_eq!(tick(&mut ledger, 1), 1);
        assert_eq!(ledger.dirty.len(), 0, "两槽均已写入，脏行清空");
        assert_eq!(tick(&mut ledger, 0), 0);
        assert_eq!(ledger.dirty_writes_total, 2);

        ledger.remove(slot).unwrap();
        assert_eq!(ledger.dirty.len(), 1);
        assert_eq!(ledger.slots.alloc(), Some(slot));
    }

    #[test]
    fn failed_flush_preserves_dirty_bitmask_atomically() {
        let mut ledger = LightLedger::new();
        let _ = ledger.spawn(LightRecord::DEAD).unwrap();
        let _ = ledger.spawn(LightRecord::DEAD).unwrap();
        let mut calls = 0usize;
        let res = ledger.flush_dirty(0, |_, _| {
            calls += 1;
            if calls == 2 {
                Err(VulkanError::Contract("模拟写失败".into()))
            } else {
                Ok(())
            }
        });
        assert!(res.is_err());
        assert_eq!(ledger.dirty.len(), 2);
        assert!(ledger.dirty.iter().all(|(_, m)| *m == ALL_FRAME_SLOTS_MASK));
        assert_eq!(tick(&mut ledger, 0), 2);
        assert_eq!(tick(&mut ledger, 1), 2);
        assert!(ledger.dirty.is_empty());
    }

    #[test]
    fn reuse_slot_resets_full_frame_bitmask() {
        let mut ledger = LightLedger::new();
        let s0 = ledger.spawn(LightRecord::DEAD).unwrap();
        ledger.remove(s0).unwrap();
        assert_eq!(tick(&mut ledger, 0), 1);
        let s1 = ledger
            .spawn(LightRecord::point(
                [0.0; 3],
                0.0,
                [1.0, 1.0, 1.0],
                1.0,
                false,
            ))
            .unwrap();
        assert_eq!(s0, s1);
        let entry = ledger.dirty.iter().find(|(s, _)| *s == s1).unwrap();
        assert_eq!(entry.1, ALL_FRAME_SLOTS_MASK);
    }

    #[test]
    fn update_and_remove_reject_empty_slot() {
        let mut ledger = LightLedger::new();
        assert!(ledger.update(0, LightRecord::DEAD).is_err());
        assert!(ledger.remove(0).is_err());
        let slot = ledger.spawn(LightRecord::DEAD).unwrap();
        ledger.remove(slot).unwrap();
        assert!(ledger.remove(slot).is_err());
    }

    #[test]
    fn pack_layout() {
        let r = LightRecord::spot(SpotLightDesc {
            pos: [1.0, 2.0, 3.0],
            radius: 10.0,
            color: [0.5, 0.6, 0.7],
            intensity: 4.0,
            dir: [0.0, -1.0, 0.0],
            inner_angle: 0.3,
            outer_angle: 0.6,
            shadow: false,
        });
        let bytes = r.pack();
        assert_eq!(bytes.len(), LIGHT_RECORD_SIZE as usize);
        let read_f32 = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        assert_eq!(read_f32(12), 10.0);
        assert_eq!(read_f32(28), 4.0);
        assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 0x100);
        assert!((read_f32(36) - bevy::math::ops::cos(0.3f32)).abs() < 1e-6);
        assert!((read_f32(40) - bevy::math::ops::cos(0.6f32)).abs() < 1e-6);
        assert_eq!(read_f32(52), -1.0);
        assert_eq!(LightRecord::DEAD.pack(), [0u8; 64]);
        assert_eq!(r.light_type(), 1);
    }
}
