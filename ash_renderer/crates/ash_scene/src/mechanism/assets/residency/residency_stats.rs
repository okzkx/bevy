//! 驻留管理器读数资源（每 tick 刷新，供 BRP 与面板只读观测，不回灌绘制路径）。

use bevy::prelude::Resource;

/// 驻留管理器读数（每 tick 刷新，BRP census/egui 读数口；只进计量，不进绘制路径）。
#[derive(Resource, Default, Clone)]
pub struct ResidencyStats {
    pub enabled: bool,
    /// mesh 驻留预算（0 = 不设限）。
    pub budget_mesh_bytes: u64,
    /// mesh 驻留实占（顶点+索引，recycle_ledger 现读）。
    pub used_mesh_bytes: u64,
    /// 驻留贴图张数。
    pub resident_images: usize,
    /// 驻留 mesh 身份数。
    pub resident_meshes: usize,
    /// 请求半径内的非驻留身份（= 请求中/待重传，冷却期外）。
    pub requested: usize,
    /// 冷却期内的身份（刚淘汰，防抖窗）。
    pub cooling: usize,
    /// 淘汰累计（身份个数）。
    pub ejected_total: u64,
    /// 请求触发累计（mark_dirty 的行次）。
    pub requested_rows_total: u64,
    /// 本 tick 淘汰数/请求行数（逐 tick 刷新）。
    pub ejected_last: usize,
    pub requested_rows_last: usize,
    /// 预算装不下请求半径内全部身份（淘汰已触及请求区，如实报出）。
    pub over_budget: bool,
    /// 账本行数（规模口径）。
    pub rows: usize,
    // —— 细粒度段（fine_grained 开时填充）——
    /// 贴图驻留预算（0 = 不设限）。
    pub budget_image_bytes: u64,
    /// 贴图驻留实占（resident_bytes 现读）。
    pub used_image_bytes: u64,
    /// 贴图超预算（候选耗尽仍超，如实报出）。
    pub over_budget_image: bool,
    /// 细粒度开关快照。
    pub fine_grained: bool,
    /// LOD 变体档驻留条数（level 1..3 的组×档条目）。
    pub lod_levels_resident: usize,
    /// LOD 变体档淘汰累计（条目数）。
    pub lod_levels_ejected_total: u64,
    /// 保底锚开关快照。
    pub floor_anchor: bool,
    /// 保底档驻留的组数（登记组中保底变体在池的组数）。
    pub floor_groups_resident: usize,
    // —— GPU 缺口请求段（gap_mode != Off 时填充）——
    /// 缺口模式快照（读数面字符串 = GapMode::as_str）。
    pub gap_mode: &'static str,
    /// 快照中非零缺口槽数（逐槽位图非零的槽，采样帧 = 两帧前）。
    pub gap_slots_last: usize,
    /// 缺口去重后的基准身份数（组级归并）。
    pub gap_assets_last: usize,
    /// 本 tick 缺口触发的置脏行数。
    pub gap_rows_last: usize,
    /// 缺口触发置脏行累计。
    pub gap_rows_total: u64,
    /// 陈旧缺口丢弃累计（槽已无对应行——快照两帧延迟内的行清账/槽回收）。
    pub gap_stale_total: u64,
}

impl ResidencyStats {
    /// 逐 tick 动作读数清零（请求行/淘汰/缺口的 `*_last` 字段）。`requested`
    /// 与 `floor_groups_resident` 不在此列：各早退路径语义不同，由调用方定。
    pub(super) fn reset_tick_counters(&mut self) {
        self.requested_rows_last = 0;
        self.ejected_last = 0;
        self.gap_slots_last = 0;
        self.gap_assets_last = 0;
        self.gap_rows_last = 0;
    }
}
