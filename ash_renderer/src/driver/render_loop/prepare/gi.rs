//! 表面缓存帧侧编排：Volume 跟随（各级整数体素偏移）→ 写 GI UBO/清计数 →
//! 组装 ④.5 段录制束（回收三件 + 播种 + ⑧ 段视图）。GI 关/无相机整段返回 None，
//! 帧路径与无 GI 时逐位一致。
//!
//! 状态都在 [`GiFrameLocal`]：上一帧 view_proj（重投影用）、上一帧各级偏移（滚动
//! 只在偏移变化的帧录）、连续帧号（心跳）与"上一帧是否开着"（重开首帧强制滚动一次）。

use ash::vk;
use bevy::ecs::error::BevyError;
use bevy::ecs::system::SystemParam;
use bevy::math::{IVec3, Mat4};
use bevy::prelude::*;

use crate::common::error_syntax::ResultTierExt;
use crate::driver::view::FrameView;
use crate::render::{
    alloc_grid, bounce_alloc_groups, emissive_build_groups, emissive_build_groups_for,
    estimation_groups, eviction_groups, gi_cascade_offsets, light_sampling_groups, pack_alloc_push,
    pack_denoise_push, pack_emissive_build_push, pack_light_sampling_push, pack_screen_gather_push,
    pack_spatial_filter_push, pack_temporal_filter_push, pack_upsample_push, pack_view_push,
    pack_voxel_wire_push, plan_estimation_budget, scrolling_groups, spatial_filter_groups,
    upsample_groups, DescSet, GiAllocDraw, GiBounceAllocDraw, GiDenoiseDraw, GiEmissiveBuildDraw,
    GiEstimationDraw, GiFrameDraw, GiGateConfig, GiGateSnapshot, GiGateState, GiGateTier,
    GiLightSampleDraw, GiPipelines, GiScreenGatherDraw, GiSettings, GiSpatialFilterDraw,
    GiTemporalFilterDraw, GiUpsampleDraw, GiViewDraw, LightClusterTable, LightRecord, ScgiTargets,
    SurfaceCacheTable, SurfaceCacheUniformsData, DENOISE_STEPS, EVICT_AGE,
    GI_BOUNCE_REQUEST_CAPACITY, GI_EMISSIVE_CHANGED_CAPACITY, MAX_CASCADES, UPDATE_MAX,
};

/// draw_frame 的 GI 段跨帧状态。
pub(crate) struct GiFrameLocal {
    /// 上一帧 view_proj（种子重投影；本段只写）。
    pub(crate) prev_view_proj: Mat4,
    /// 上一帧各级偏移（滚动触发判定）。
    pub(crate) prev_offsets: [IVec3; MAX_CASCADES],
    /// 帧号（心跳/淘汰距离；只在开 GI 的帧递增）。
    pub(crate) frame_index: u32,
    /// 上一帧是否开着（重开首帧强制滚动一次）。
    pub(crate) was_enabled: bool,
    /// 静态收敛门控状态机（11.8）：连续静止帧数、冻结标志、跳过计数。
    pub(crate) gate: GiGateState,
    /// 门控配置（环境变量只在首次取用时读一次，避免每帧一次 syscall）。
    pub(crate) gate_config: Option<GiGateConfig>,
    /// 自发光表增量是否允许（`ASH_GI_EMISSIVE_INCREMENTAL`，同样只读一次）。
    pub(crate) emissive_incremental: Option<bool>,
    /// 场景增量重估是否允许（`ASH_GI_PATCH_INCREMENTAL`，同样只读一次）。
    pub(crate) patch_incremental: Option<bool>,
}

impl Default for GiFrameLocal {
    fn default() -> Self {
        Self {
            prev_view_proj: Mat4::IDENTITY,
            prev_offsets: [IVec3::ZERO; MAX_CASCADES],
            frame_index: 0,
            was_enabled: false,
            gate: GiGateState::default(),
            gate_config: None,
            emissive_incremental: None,
            patch_incremental: None,
        }
    }
}

/// 自发光表增量重建的输入（11.8.7 只场景变档）：本帧模型脏实体对应的对象表槽。
///
/// 空 `slots` = 全量重建。非空且满足 [`Self::incremental`] 时，`emissive_build` 只重写
/// 这些对象槽在表里的区间（原地覆盖），省掉每帧扫 `object_capacity` 个对象的整数开销。
#[derive(Clone, Copy)]
pub(crate) struct EmissiveIncrement<'a> {
    /// 本帧模型矩阵改动行的对象表槽（已去重，未驻留行已滤掉）。
    pub(crate) slots: &'a [u32],
    /// 账本是否"只有模型矩阵在动"（其余五项全空，见 `InstanceLedger::model_only_change`）。
    pub(crate) model_only: bool,
    /// 本帧是否有 LOD 表待写（实例槽可能换位 → 原地覆盖前提不成立）。
    pub(crate) lod_pending: bool,
}

impl EmissiveIncrement<'_> {
    /// 能不能走原地覆盖：只有模型矩阵在动、没有 LOD 换位、变更槽数不超过 push 容量。
    ///
    /// 超容量退全量而不是分批：一次全量不过是每帧多扫一遍对象表（2^17 个线程槽），
    /// 比"分批 + 跨帧半新半旧"简单且不会留下半个增量帧。
    #[must_use]
    pub(crate) fn incremental(&self) -> bool {
        self.model_only
            && !self.lod_pending
            && !self.slots.is_empty()
            && self.slots.len() <= GI_EMISSIVE_CHANGED_CAPACITY
    }

    /// 实际喂给 `emissive_build` 的槽列表（不可增量 / 开关关闭时为空 → 全量）。
    #[must_use]
    pub(crate) fn applied(&self, enabled: bool) -> &[u32] {
        if enabled && self.incremental() {
            self.slots
        } else {
            &[]
        }
    }
}

/// draw_frame 的表面缓存取用束。
#[derive(SystemParam)]
pub(crate) struct GiInput<'w> {
    pub(crate) settings: Res<'w, GiSettings>,
    pub(crate) tables: ResMut<'w, SurfaceCacheTable>,
    pub(crate) pipelines: Res<'w, GiPipelines>,
    /// 1/4 屏幕目标（随 swapchain 尺寸懒重建）。
    pub(crate) scgi: ResMut<'w, ScgiTargets>,
}

/// 空间滤波的抖动样本数（Unity `SpatialFiltering` 同款默认 4）。
const SPATIAL_FILTER_TAPS: u32 = 4;

/// 组装本帧 GI 录制束；返回 None = GI 关/无相机（整段跳过）。
///
/// 顺序即依赖：偏移 → 写 UBO（须在 wait_for_slot 之后）→ 清本槽计数 → 组装束。
#[expect(
    clippy::too_many_arguments,
    reason = "帧侧编排函数的输入就是这些资源的借用，收结构体只会多一层解构"
)]
pub(crate) fn prepare_gi(
    gi: &mut GiInput<'_>,
    local: &mut GiFrameLocal,
    gate: &GiGateSnapshot,
    slot: usize,
    extent: vk::Extent2D,
    view: &FrameView<'_>,
    frame_set: DescSet,
    gbuffer_set: DescSet,
    ibl_set: DescSet,
    ldr: (vk::ImageView, vk::Image, vk::Extent2D),
    instance_set: DescSet,
    shadow_set: DescSet,
    texture_set: DescSet,
    ray_set: Option<DescSet>,
    instance_count: u32,
    lights: &LightClusterTable,
    emissive_increment: EmissiveIncrement<'_>,
) -> Result<Option<GiFrameDraw>, BevyError> {
    let settings = &*gi.settings;
    if !settings.enabled {
        local.was_enabled = false;
        return Ok(None);
    }
    // 无相机 = 没有播种源也没有焦点：不录（空场景判定线）
    let Some(camera) = view.camera else {
        local.was_enabled = false;
        return Ok(None);
    };
    // —— 静态收敛冻结帧（11.8）：整条 GI 链本帧不录，合成端继续读上一全量帧的
    // 「全分辨率辐照度」（单缓冲持久图，布局恒 GENERAL，见 `ScgiTargets` 建表注释）。
    //
    // 这里**不能**复刻上面两个早退分支的 `local.was_enabled = false`：
    // ① 那一位是 `history_contiguous` 的来源，置假会让重开首帧当成"历史断裂"，
    //    时域滤波被迫丢弃已经收敛的历史（判定线④）；
    // ② 下面四行状态推进同样必须整段跳过——`frame_index` 一旦推进，
    //    `temporal_filter.wgsl` 的 `expected_frame = frame_index - 1` 就对不上缓冲里
    //    的帧戳，恢复帧会白白丢历史；`prev_view_proj`/`prev_offsets` 推进则会让
    //    "偏移没变/相机没动"的判定在恢复后被自己骗过。
    //
    // 冻结期间 GL 链外的每帧工作（光源紧凑表、预算、指标读回）也不做：
    // 冻结帧不消费它们，恢复帧会按当时的 ring 状态重算一次。
    if gate.frozen {
        return Ok(None);
    }
    let config = gi.tables.config();
    let center = camera.pos;
    let offsets = gi_cascade_offsets(center, &config);
    let cascades = config.cascades as usize;
    let offsets_changed =
        !local.was_enabled || offsets[..cascades] != local.prev_offsets[..cascades];
    let frame_index = local.frame_index;
    // GI 帧号在关态冻结，不能只凭相邻帧戳认定历史连续。
    let history_contiguous = local.was_enabled;

    // —— 只相机动档（11.8.6）：world-side 缓存整段复用，只录 `alloc` + 时域 + 屏幕链。
    //
    // 前置是**级联偏移没变**：`scrolling` 正是在偏移变化时把滚出窗口的 cell 注销掉，
    // 而世界→存储的映射是 `(floor(p/v) + res/2) mod res`（`gi_cell.wgsl`，offset 被
    // 代数消掉）。偏移一变就必须先跑 scrolling，否则旧 cell 的 patch 注册会留在新
    // 世界位置上——所以偏移变化直接退全量，而不是在这里省。
    //
    // 复用之所以安全：world-side 全部是世界空间量（辐照度、自发光表、光源表），与相机
    // 无关；唯一会失效的是"新露出的 cell 还没播种"，那由 `alloc` 补上。
    let screen_only = gate.tier == GiGateTier::ScreenOnly && !offsets_changed;
    let world_side = !screen_only;

    // 把活灯按紧凑顺序写进本帧槽的光源表（清单与 estimation 都按 0..light_count 索引）。
    // 每帧重写 16 KiB：比"变更检测 + 增量"简单，且环表的槽号是持久分配的、不能直接当紧凑下标。
    // 只相机动档没有消费者（estimation 与清单都不录），整段跳过省下这次上传。
    let light_records: Vec<LightRecord> = if world_side {
        lights
            .active_light_slots()
            .into_iter()
            .filter_map(|slot| lights.light_record(slot))
            .collect()
    } else {
        Vec::new()
    };
    let light_count = light_records.len() as u32;
    if world_side {
        gi.tables
            .write_gi_lights(slot, &light_records)
            .or_fatal("光源紧凑表写入失败，渲染链无法继续")?;
    }
    // 清单条数：有灯才采；上限是清单容量（超过就按容量截断，不报错）
    let light_sample_count = if light_count == 0 {
        0
    } else {
        settings
            .light_samples
            .min(crate::render::GI_LIGHT_SAMPLE_CAPACITY)
    };

    // 预算：活跃 patch 数取 ring 水位（上一帧的计数，一次 48B 主机读，误差一帧）
    let mut ring_words = [0u8; crate::render::RING_CONFIG_WORDS * 4];
    gi.tables
        .ring()
        .read(0, &mut ring_words)
        .or_fatal("GI ring 配置读失败，渲染链无法继续")?;
    let active_patches = u32::from_le_bytes([
        ring_words[crate::render::RING_ACTIVE * 4],
        ring_words[crate::render::RING_ACTIVE * 4 + 1],
        ring_words[crate::render::RING_ACTIVE * 4 + 2],
        ring_words[crate::render::RING_ACTIVE * 4 + 3],
    ]);
    // 整理的按需门控：读配置的区间长度 == 活跃数 ⇒ ring 里没有洞，整段跳过。
    // 否则每帧都要重扫并重写整个 ring——稳态下 `defrag_moved` 会等于活跃池，
    // 等于"每帧把全场搬一遍"（白烧带宽，并在补上 b14/b15 之前冲掉时域历史）。
    let word = |index: usize| {
        u32::from_le_bytes([
            ring_words[index * 4],
            ring_words[index * 4 + 1],
            ring_words[index * 4 + 2],
            ring_words[index * 4 + 3],
        ])
    };
    let ring_flip = word(crate::render::RING_FLIP) as usize;
    let ring_count = word(crate::render::RING_CONFIGS + ring_flip * 4 + 1);
    // 空洞比例低于阈值就先不整理：槽位有效性由 cell↔patch 双表互指保证（陈旧槽只会被当死项
    // 忽略），稀疏 12% 以内只是少量空槽，压紧的收益抵不过"每帧搬整场"的带宽。超过阈值才开波。
    const DEFRAG_HOLE_PERCENT: u32 = 12;
    let holes = ring_count.saturating_sub(active_patches);
    // 双条件：空洞比例过阈值，或者 ring 区间已经涨到池容量的一半（安全阀——比例门控下
    // 长期稀疏也只是浪费扫描范围，但区间一旦逼近容量就必须压紧，否则 `start + offset`
    // 绕圈会把条目覆盖掉）。
    let ring_holey = ring_count > 0
        && (holes * 100 >= ring_count * DEFRAG_HOLE_PERCENT
            || ring_count * 2 >= config.capacity.max(1));
    let budget_plan =
        plan_estimation_budget(active_patches, settings.samples.max(1), settings.budget);

    // 11.8.7：自发光表本帧走增量还是全量，必须在**清计数之前**定下来——
    // 增量帧不重扫整表、不会重新累加 `counters[14]`，那一格要沿用同槽上一次全量帧
    // 留下的总数，否则 estimation 读到 0，自发光采样整段消失。
    let emissive_incremental_allowed = *local
        .emissive_incremental
        .get_or_insert_with(crate::render::emissive_incremental_enabled);
    let emissive_changed: &[u32] = if world_side && settings.estimation && instance_count > 0 {
        emissive_increment.applied(emissive_incremental_allowed)
    } else {
        &[]
    };
    // 11.8.7 第 2 项：场景增量重估的开关与脏球条数。判据与自发光增量**同源**——
    // 两者读同一张"模型脏槽"清单（`EmissiveIncrement::slots`），所以"自发光走增量"
    // 与"estimation 只估邻域"总是同进同出：脏球正是 emissive_build 的增量帧写的。
    let patch_gate_allowed = *local
        .patch_incremental
        .get_or_insert_with(crate::render::patch_incremental_enabled);
    let patch_gate_on = patch_gate_allowed
        && settings.estimation
        && !emissive_changed.is_empty()
        && emissive_changed.len() <= crate::render::GI_PATCH_DIRTY_CAPACITY as usize;

    let data = SurfaceCacheUniformsData {
        prev_view_proj: local.prev_view_proj,
        target_pos: center,
        voxel_min: config.voxel_min,
        res: config.res,
        cascades: config.cascades,
        capacity: config.capacity,
        cascade_offsets: offsets,
        defrag_waves: settings.defrag_waves.min(16),
        normal_source: settings.normal_source,
        // bit0 = 分配/种子总开关；bit1 = 用上一帧屏幕辐照度播种。
        seed_enabled: u32::from(settings.seed) | (u32::from(settings.patch_seeding) << 1),
        bounce_alloc: u32::from(settings.estimation && settings.bounce_alloc),
        frame_index,
        evict_age: EVICT_AGE,
        // bounce 分配开关（frame.z）：只有估计真的在跑时才算"多跳"，否则淘汰
        // 分支（rank 0→1、本轮不淘汰）会因为 multi_bounce 默认开而被误触发。
        bounce_enabled: u32::from(settings.estimation && settings.multi_bounce),
        update_max: UPDATE_MAX,
        samples: budget_plan.samples,
        warmup: settings.warmup.max(1),
        multi_bounce: u32::from(settings.estimation && settings.multi_bounce),
        light_samples: settings.light_samples,
        short_hysteresis: settings.short_hysteresis,
        emissive_intensity: settings.emissive_intensity,
        light_count,
        light_sample_count,
        estimation_stride: budget_plan.stride,
        estimation_active: active_patches,
        scene_gate: [
            u32::from(patch_gate_on),
            UPDATE_MAX,
            if patch_gate_on {
                emissive_changed.len() as u32
            } else {
                0
            },
            0,
        ],
    };
    gi.tables
        .write_uniforms(slot, &data)
        .or_fatal("GI UBO 写入失败，渲染链无法继续")?;
    if emissive_changed.is_empty() {
        gi.tables
            .clear_counters(slot)
            .or_fatal("GI 计数缓冲清零失败，渲染链无法继续")?;
    } else {
        gi.tables
            .clear_counters_keep_emissive(slot)
            .or_fatal("GI 计数缓冲清零失败，渲染链无法继续")?;
    }

    local.prev_view_proj = view.view_proj;
    local.prev_offsets = offsets;
    local.frame_index = frame_index.wrapping_add(1);
    local.was_enabled = true;

    let pipelines = &*gi.pipelines;
    let gi_set = gi.tables.set(slot);
    // 没有洞就一波都不录：整理只在"真的需要压紧"时才跑
    let waves = if ring_holey {
        settings.defrag_waves.min(16)
    } else {
        0
    };
    // 种子历史：`alloc` 在 `screen_gather` 之前录制，1/4 目标里是**上一帧**的去噪终值；
    // 最终结果落在哪个缓冲由 `denoise_passes` 的奇偶决定（与 upsample 读同一张，
    // 见下方 upsample 的 `target_set`），这里必须选同一张，否则种的是上一帧的中间结果。
    let history_reverse = settings.denoise_passes % 2 == 1;
    let history_set = if history_reverse {
        gi.scgi.set_reverse()
    } else {
        gi.scgi.set()
    };
    // 首帧/尺寸重建后目标未写过，`initialized` 为假 → 全部走 IBL 种子。
    let history_valid = u32::from(settings.scgi && gi.scgi.initialized());
    let alloc = settings.seed.then(|| {
        let (low, groups) = alloc_grid(extent);
        GiAllocDraw {
            pass: pipelines.alloc(),
            push: pack_alloc_push(
                low,
                extent,
                frame_index,
                settings.normal_source,
                history_valid,
            ),
            groups,
            frame_set,
            gbuffer_set,
            ibl_set,
            scgi_set: history_set,
        }
    });
    // 自发光表：估计开且光线求交开着就每帧重建（顶点/索引池要带 storage）
    let object_capacity = crate::render::OBJECT_TABLE_CAPACITY;
    let emissive_build = if world_side && settings.estimation && instance_count > 0 {
        match (ray_set, pipelines.emissive_build()) {
            (Some(ray_set), Some(pass)) => {
                gi.tables.note_emissive_build(emissive_changed.len() as u32);
                Some(GiEmissiveBuildDraw {
                    pass,
                    push: pack_emissive_build_push(object_capacity, emissive_changed),
                    groups: if emissive_changed.is_empty() {
                        emissive_build_groups(object_capacity)
                    } else {
                        emissive_build_groups_for(emissive_changed.len())
                    },
                    gi_set,
                    instance_set,
                    ray_set,
                    texture_set,
                })
            }
            _ => None,
        }
    } else {
        None
    };
    // 清单：估计开、有实例（要 TLAS）、有灯、光线求交开着才录
    let light_sampling =
        if world_side && settings.estimation && instance_count > 0 && light_sample_count > 0 {
            match (ray_set, pipelines.light_sampling()) {
                (Some(ray_set), Some(pass)) => Some(GiLightSampleDraw {
                    pass,
                    push: pack_light_sampling_push(light_sample_count, light_count),
                    groups: light_sampling_groups(light_sample_count),
                    gi_set,
                    instance_set,
                    ray_set,
                    texture_set,
                }),
                _ => None,
            }
        } else {
            None
        };
    // bounce 分配：只在估计 + 多跳 + 申请开关都开着时录（关掉时请求表无人写）
    let bounce_alloc =
        if world_side && settings.estimation && settings.multi_bounce && settings.bounce_alloc {
            pipelines.bounce_alloc().map(|pass| GiBounceAllocDraw {
                pass,
                groups: bounce_alloc_groups(GI_BOUNCE_REQUEST_CAPACITY),
                gi_set,
            })
        } else {
            None
        };
    let cover = settings.cover_enabled().then(|| pipelines.cover());
    // estimation：估计开关 + 有实例（0 实例时 TLAS 从未构建，绝不能打射线）+
    // 光线求交开着（关闭时求交集不存在，管线也不建）。只相机动档不录——这一条是整个
    // 11.8.6 省下的主要 GPU 开销（射线求交估计）。
    let estimation = if world_side && settings.estimation && instance_count > 0 {
        match (ray_set, pipelines.estimation()) {
            (Some(ray_set), Some(pass)) => Some(GiEstimationDraw {
                pass,
                groups: estimation_groups(config.capacity),
                frame_set,
                gi_set,
                instance_set,
                ray_set,
                shadow_set,
                texture_set,
            }),
            _ => None,
        }
    } else {
        None
    };
    // 空间滤波：整条屏幕链由 `scgi` 把关——`scgi = 0` 时这里一条都不录，
    // 于是"关 = 基线且零新增命令"成立。`scgi = 1` 时即使空间滤波开关关掉也**仍然录**，
    // push 里 enabled=0 → shader 直拷，`filtered` 表因此永远是"本帧可消费的完整一份"。
    //
    // 只相机动档里 `estimation` 不录，但屏幕链仍要跑——它读的是**上一全量帧**留下的
    // `filtered_irradiance1`（b15），那份就是"可在新机位下复用的世界空间辐照度"。
    let screen_chain = settings.scgi && (screen_only || estimation.is_some());
    // 空间滤波与 estimation 成对冻结（审计 Trap A）：`spatial_filter.wgsl` 按
    // `gi.frame.x & 1` 选 b3/b4 的读源，而 `estimation.wgsl:336` 定义
    // `write_second = (gi.frame.x & 1) == 1`。estimation 不写时两份是不同代，
    // 继续按帧号翻转会交替喂 N 与 N−1 代，1/4 目标会两帧一闪烁。
    // 时域滤波同理跟着冻结，否则它会把没更新的 A 混进 B、并把 B 的帧戳推到本帧，
    // 让下一次全量帧误判"历史有效"。
    let spatial_filter = (world_side && screen_chain).then(|| GiSpatialFilterDraw {
        pass: pipelines.spatial_filter(),
        push: pack_spatial_filter_push(
            settings.spatial_filter,
            SPATIAL_FILTER_TAPS,
            frame_index,
            config.capacity,
            settings.spatial_radius,
        ),
        groups: spatial_filter_groups(config.capacity),
        frame_set,
        gi_set,
    });
    // 时域后滤波：跟空间滤波同生灭（没有 A 就没有可混合的输入）。关态同样录，
    // push 里 enabled=0 → B = A 直拷。
    let temporal_filter = spatial_filter.as_ref().map(|_| GiTemporalFilterDraw {
        pass: pipelines.temporal_filter(),
        push: pack_temporal_filter_push(
            settings.temporal_filter && history_contiguous,
            config.capacity,
            frame_index,
            settings.temporal_smoothing,
        ),
        groups: spatial_filter_groups(config.capacity),
        frame_set,
        gi_set,
    });
    // 1/4 屏幕查表：时域滤波之后跑（读 B）。目标图已在帧首 ensure 过，尺寸为 0 说明
    // 还没建（首帧前）——此时不录，下帧补上。只相机动档没有本帧的时域滤波，仍要跑
    // （这正是本档的目的），所以条件里带上 `screen_only`。
    let screen_gather = if screen_only || temporal_filter.is_some() {
        let low = gi.scgi.low_extent();
        if low.width == 0 || low.height == 0 {
            None
        } else {
            Some(GiScreenGatherDraw {
                pass: pipelines.screen_gather(),
                push: pack_screen_gather_push(
                    low,
                    extent,
                    frame_index,
                    settings.normal_source,
                    settings.lookup_samples,
                ),
                groups: alloc_grid(extent).1,
                frame_set,
                gi_set,
                gbuffer_set,
                target_set: gi.scgi.set(),
            })
        }
    } else {
        None
    };
    // 去噪与上采样：跟着查表走。去噪每遍换一次描述符集（P0→P1、P1→P0 交替），
    // 遍数 0 时上采样直接读 P0。
    let denoise = screen_gather.as_ref().map_or_else(Vec::new, |_| {
        let low = gi.scgi.low_extent();
        (0..settings.denoise_passes)
            .map(|k| GiDenoiseDraw {
                pass: pipelines.denoise(),
                push: pack_denoise_push(
                    low,
                    extent,
                    DENOISE_STEPS[k as usize % DENOISE_STEPS.len()],
                ),
                groups: alloc_grid(extent).1,
                frame_set,
                gbuffer_set,
                target_set: if k % 2 == 0 {
                    gi.scgi.set()
                } else {
                    gi.scgi.set_reverse()
                },
            })
            .collect()
    });
    let upsample = screen_gather.as_ref().map(|_| {
        let low = gi.scgi.low_extent();
        // 去噪遍数为奇数时最终结果在 P1（反方向集），偶数时在 P0（主方向集）
        let target_set = if settings.denoise_passes % 2 == 1 {
            gi.scgi.set_reverse()
        } else {
            gi.scgi.set()
        };
        GiUpsampleDraw {
            pass: pipelines.upsample(),
            push: pack_upsample_push(low, extent, u32::from(settings.upsample_bilinear)),
            groups: upsample_groups(extent),
            frame_set,
            gbuffer_set,
            target_set,
        }
    });
    let marker = settings.markers_enabled().then(|| pipelines.marker());
    // 体素格子线框：与覆盖图/方片正交。每条棱两个顶点、按棱实例化，实例数 = 级联×res³×3。
    let wire = settings.voxel_wire_enabled().then(|| pipelines.wire());
    let wire_edges = config.cascades * config.res * config.res * config.res * 3;
    let wire_options = u32::from(settings.voxel_wire_finest_only) << 1;
    let view_draw = (cover.is_some() || marker.is_some() || wire.is_some()).then(|| GiViewDraw {
        cover,
        marker,
        wire,
        wire_push: pack_voxel_wire_push(
            settings.view,
            wire_options,
            extent,
            settings.voxel_wire_shrink,
        ),
        wire_edges,
        push: pack_view_push(settings.view, settings.normal_source, extent),
        frame_set,
        gbuffer_set,
        gi_set,
        // 视图 14/15 读 SCGI 全分辨率辐照度
        scgi_set: gi.scgi.sample_set(),
        capacity: config.capacity,
        ldr_view: ldr.0,
        ldr_image: ldr.1,
        extent: ldr.2,
    });
    Ok(Some(GiFrameDraw {
        world_side,
        scrolling: offsets_changed.then(|| pipelines.scrolling()),
        scrolling_groups: scrolling_groups(config.cascades, config.res),
        eviction: pipelines.eviction(),
        eviction_groups: eviction_groups(config.capacity),
        defrag: pipelines.defrag(),
        defrag_waves: waves,
        alloc,
        emissive_build,
        light_sampling,
        estimation,
        bounce_alloc,
        spatial_filter,
        temporal_filter,
        screen_gather,
        denoise,
        upsample,
        gi_set,
        view: view_draw,
    }))
}
