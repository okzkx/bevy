//! 缺口快照的帧侧单元：缺口请求链（细粒度流送）里"GPU 侧发现缺什么 → CPU 侧
//! 驻留管理器补传"的桥——帧起复用 scratch 采样缺口标记环成快照，驻留管理器 tick 与
//! BRP census 都只读快照，不直读环。

use bevy::prelude::*;

use crate::{
    common::error_syntax::ResultTierExt,
    render::{instance_abi::GAP_MARK_SIZE, InstanceTable},
    scene::GapSnapshot,
};

use crate::driver::render_loop::frame_input::PassFrame;
use crate::driver::ring::read_ring_into;

/// 缺口快照采样：帧起在 fence 保护内读缺口标记环，全程复用 `scratch` 与 `gap.bits`（零每帧堆分配）。
pub(super) fn sample_gaps(
    pf: &PassFrame,
    gap: &mut GapSnapshot,
    instances: &mut InstanceTable,
    cull_skipped: bool,
    scratch: &mut Vec<u8>,
) -> Result<(), BevyError> {
    if pf.bound > 0 {
        let len = pf.bound as usize * GAP_MARK_SIZE as usize;
        read_ring_into(
            instances.gap_mark_ring(pf.slot),
            len,
            scratch,
            &mut gap.bits,
        )
        .or_fatal("缺口标记环读数失败，渲染链无法继续")?;
        // 缺席槽清零由 cull dispatch 负责；本帧未 dispatch（剔除与阴影都关）时由 host 补零。
        // 坑：补零必须在快照读数之后，先清会抹掉两帧前 build_indirect 写下的缺口。
        if cull_skipped {
            scratch[..len].fill(0);
            instances
                .gap_mark_ring(pf.slot)
                .write(0, &scratch[..len])
                .or_fatal("缺口标记环零填充失败，渲染链无法继续")?;
        }
    } else {
        gap.bits.clear();
    }
    gap.bound = pf.bound;
    Ok(())
}
