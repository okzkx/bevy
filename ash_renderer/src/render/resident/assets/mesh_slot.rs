//! 网格池区间、驻留账本行与空闲区间合并算术（纯 CPU，不碰 Vulkan 句柄）。

use crate::render::core::asset::mesh_convert::VERTEX_STRIDE;

/// 池内一段已分配区间（字节）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolRange {
    pub offset: u64,
    pub size: u64,
}

/// 一个已驻留网格的账本行：池内区间 + 计数 + 包围盒 + 上传票据。
#[derive(Clone, Copy, Debug)]
pub struct MeshSlot {
    /// 顶点区间（offset 按 36B `VERTEX_STRIDE` 对齐）。
    pub vertex: PoolRange,
    /// 索引区间（offset 按 4B 对齐）。
    pub index: PoolRange,
    pub vertex_count: u32,
    pub index_count: u32,
    /// 局部包围盒（min, max；转换时逐点扫出），写进对象表记录。
    pub local_aabb: ([f32; 3], [f32; 3]),
    /// 发布本内容的上传批次票据：图形提交在 GPU 侧等它；CPU 只在回收/扩容/退出时等。
    /// 0 = 初始分配批（无拷贝）。
    pub ticket: u64,
}

impl MeshSlot {
    /// `vkCmdDrawIndexed` 的 vertexOffset = 字节偏移 ÷ 36（[`VERTEX_STRIDE`]）。
    #[must_use]
    pub fn vertex_base(&self) -> u32 {
        (self.vertex.offset / VERTEX_STRIDE) as u32
    }

    /// `vkCmdDrawIndexed` 的 firstIndex = 字节偏移 ÷ 4（U32）。
    #[must_use]
    pub fn first_index(&self) -> u32 {
        (self.index.offset / 4) as u32
    }
}

/// 扩容统计（正常上传不计入）：扩容次数与累计停顿。
#[derive(Default, Clone, Copy)]
pub struct MaintenanceLedger {
    /// 显式扩容（含迁移）次数。
    pub grow_count: u32,
    /// 扩容路径里"等在飞上传 + 迁移 + 等帧槽 fence"的累计停顿（毫秒）。
    pub pause_ms_total: u128,
}

/// 回收账：累计退场量 + 待回收/空闲区间的当前状态。驻留字节随卸载回落，而 used 游标是
/// 历史峰值只增不减（复用不推进），两者分开报。
#[derive(Default, Clone, Copy)]
pub struct RecycleLedger {
    /// 累计退场的驻留条目数（含替换换下的旧条目）。
    pub retired_slots_total: u64,
    /// 累计退场的区间字节（顶点/索引分列）。
    pub retired_vertex_bytes_total: u64,
    pub retired_index_bytes_total: u64,
    /// 当前待回收的区间组数。
    pub graveyard_groups: usize,
    /// 当前可复用的空洞数与字节。
    pub free_ranges: usize,
    pub free_vertex_bytes: u64,
    pub free_index_bytes: u64,
    /// 当前驻留条目实占字节。
    pub resident_vertex_bytes: u64,
    pub resident_index_bytes: u64,
}

/// 按偏移排序并合并相邻空闲区间，消除碎片化空洞。
pub(super) fn coalesce_free_ranges(free: &mut Vec<PoolRange>) {
    free.retain(|r| r.size > 0);
    if free.len() <= 1 {
        return;
    }
    free.sort_unstable_by_key(|r| r.offset);
    let mut write = 0usize;
    for read in 1..free.len() {
        let next = free[read];
        let cur = &mut free[write];
        if cur.offset + cur.size == next.offset {
            cur.size += next.size;
        } else {
            write += 1;
            free[write] = next;
        }
    }
    free.truncate(write + 1);
}

/// 保守估算本批 `extra` 字节最多需要从 bump 游标划出的字节数：
/// 若单个合并后空洞已足够承接整批总字节，则 first-fit 必然全程复用该空洞，bump 需求为 0；
/// 否则按 `extra` 保守预留，避免碎片导致 alloc 越界。
#[must_use]
pub(super) fn extra_bump_needed(free: &[PoolRange], extra: u64) -> u64 {
    if extra == 0 {
        return 0;
    }
    let max_hole = free.iter().map(|r| r.size).max().unwrap_or(0);
    if max_hole >= extra {
        0
    } else {
        extra
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_merges_adjacent_and_drops_empty_ranges() {
        let mut ranges = vec![
            PoolRange {
                offset: 72,
                size: 36,
            },
            PoolRange { offset: 0, size: 0 },
            PoolRange {
                offset: 36,
                size: 36,
            },
            PoolRange {
                offset: 200,
                size: 72,
            },
            PoolRange {
                offset: 108,
                size: 36,
            },
        ];
        coalesce_free_ranges(&mut ranges);
        assert_eq!(
            ranges,
            vec![
                PoolRange {
                    offset: 36,
                    size: 108,
                },
                PoolRange {
                    offset: 200,
                    size: 72,
                },
            ]
        );
        assert_eq!(extra_bump_needed(&ranges, 108), 0);
        assert_eq!(extra_bump_needed(&ranges, 144), 144);
        assert_eq!(extra_bump_needed(&ranges, 0), 0);
    }

    #[test]
    fn mesh_slot_vertex_base_uses_36b_stride() {
        let slot = MeshSlot {
            vertex: PoolRange {
                offset: 36 * 10,
                size: 36 * 4,
            },
            index: PoolRange {
                offset: 4 * 24,
                size: 4 * 6,
            },
            vertex_count: 4,
            index_count: 6,
            local_aabb: ([0.0; 3], [1.0; 3]),
            ticket: 1,
        };
        assert_eq!(slot.vertex_base(), 10);
        assert_eq!(slot.first_index(), 24);
    }
}
