//! 表面缓存常驻表：cell 双表 + patch 四表 + ring 配置 + 计数 + 每帧 GI UBO，
//! 描述符集 `gi`（全 COMPUTE|FRAGMENT，视图在片元端读同一批表）。
//!
//! 生命周期：进程级（首次开 GI 后常驻；容量/分辨率变更才重建，重建前 device_wait_idle）。
//! 建表时一次性写满全 buffer（cell 表 INVALID、marks 全 0、patch 表全 0、ring/计数全 0），
//! 之后只由 GPU 读写——不能用 GPU 清零 dispatch 代替（零 size dispatch 与未初始化读都踩 VUID）。
//!
//! 内存口径（起步档 Res 32 / 4 级 / 池 65536）：
//! - cell 双表：2,097,152 × 4B × 2 = 16 MiB
//! - patch 表：几何 2 MiB + 辐照度两份 8 MiB + 统计 3 MiB + 反向指针 256 KiB
//! - ring 48B + 计数 64B × 2 槽 + GI UBO 320B × 2 槽
//!
//! PatchStatistics 是 48B：两份 vec4 之后还有 4 个 u32（state/request/update_count/heartbeat），
//! 32B 只够放两个；总表约 30.5 MiB。

use std::time::Instant;

use ash::{vk, Device};
use bevy::log::info;
use bevy::math::{IVec3, Mat4, Vec3};

use crate::common::bytes::{put_f32, put_mat4, put_u32, put_vec4};
use crate::common::error::{Result, VulkanError};

use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::binding::table::Table;
use crate::render::core::device::buffer::{
    BufferHandle, BufferRole, FrameParity, FrameRings, GpuBuffer, ResidentBuffer, ResidentUsage,
};
use crate::render::passes::gi::volume::{SurfaceCacheConfig, MAX_CASCADES};
use crate::render::passes::gi::GiGateSnapshot;
use crate::render::resident::tables::instance_table::OBJECT_TABLE_CAPACITY;
use crate::render::resident::tables::light_record::{LightRecord, LIGHT_RECORD_SIZE};
use crate::render::Context;
use crate::render::MAX_FRAMES_IN_FLIGHT;

/// GI 集的可见阶段：compute（回收/播种写）+ 片元（覆盖图读）+ 顶点（方片按实例号读
/// 几何/统计）。一份布局一份集，扩阶段只放宽不改语义。
const GI_STAGES: vk::ShaderStageFlags = stages(&[
    vk::ShaderStageFlags::COMPUTE,
    vk::ShaderStageFlags::FRAGMENT,
    vk::ShaderStageFlags::VERTEX,
]);

/// GI 描述符集：b0 cell→patch / b1 cell 分配标记 / b2 几何 / b3 辐照度 0 / b4 辐照度 1 /
/// b5 统计 / b6 patch→cell / b7 ring 配置 / b8 计数 / b9 GI UBO /
/// b10 光源紧凑表（光源侧清单的灯记录，**不是** cluster 的那份环形槽表）/
/// b11 光源侧采样清单 / b12 自发光三角形表（每帧重建）/
/// b13 bounce 分配请求表（estimation 写、同帧 bounce_alloc 消费）。
pub(crate) static GI_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "gi",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(1, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(2, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(3, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(4, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(5, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(6, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(7, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(8, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(9, DescKind::UniformBuffer, GI_STAGES),
        BindingDesc::new(10, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(11, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(12, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(13, DescKind::StorageBuffer, GI_STAGES),
        // 滤波后的 patch 辐照度 A/B（空间滤波写 A、时域滤波写 B，屏幕侧读 B）
        BindingDesc::new(14, DescKind::StorageBuffer, GI_STAGES),
        BindingDesc::new(15, DescKind::StorageBuffer, GI_STAGES),
        // 自发光对象的表内区间（11.8.7 增量表）：对象槽 → (base, valid_count)。
        BindingDesc::new(16, DescKind::StorageBuffer, GI_STAGES),
        // 场景增量重估的脏物体包围球（11.8.7 第 2 项）：每帧槽一份，emissive_build
        // 的增量帧从对象表 AABB + 模型矩阵现算写下，estimation 读它做邻域判定。
        BindingDesc::new(17, DescKind::StorageBuffer, GI_STAGES),
    ],
);

/// 每帧 GI UBO 字节数（字段偏移见 [`SurfaceCacheUniformsLayout`] 的静态断言）：
/// `prev_view_proj 64 + target_pos 16 + volume 16 + 级联 128 + ring 16 + frame 16 +
/// estimation 16 + estimation_f 16 + estimation_l 16 + scene_gate 16` = 320B。
pub const GI_UBO_SIZE: u64 = 320;
/// patch 几何记录：位置 vec4 + 法线 vec4。
pub const PATCH_GEOMETRY_SIZE: u64 = 32;
/// patch 辐照度记录：l0 / l1x / l1y / l1z 各一个 vec4。
pub const PATCH_IRRADIANCE_SIZE: u64 = 64;
/// patch 统计记录：mean + variance + 4 个 u32。
pub const PATCH_STATISTICS_SIZE: u64 = 48;

/// 每槽全部 patch 表：几何、估计双份、空间与时域滤波各一份、统计、反向 cell 指针。
const fn patch_table_bytes(capacity: u64) -> u64 {
    capacity * (PATCH_GEOMETRY_SIZE + PATCH_IRRADIANCE_SIZE * 4 + PATCH_STATISTICS_SIZE + 4)
}

/// ring 配置的字数（flip / active / watermark / pad + 两份 4 字段配置）。
pub const RING_CONFIG_WORDS: usize = 12;
pub const RING_CONFIG_SIZE: u64 = RING_CONFIG_WORDS as u64 * 4;
/// 每帧计数器字数与字节数。
/// 光源紧凑表容量：与 `light_record::LIGHT_STORE_CAPACITY` 同值（清单按它上限）。
pub const GI_LIGHT_CAPACITY: u32 = 256;
const _: () = assert!(
    GI_LIGHT_CAPACITY == crate::render::resident::tables::light_record::LIGHT_STORE_CAPACITY,
    "光源紧凑表容量必须与 cluster 侧光源常驻表一致"
);
/// 光源侧采样清单上限（每帧条数上限；`gi_set` 的 `light_samples` 不得超过它）。
pub const GI_LIGHT_SAMPLE_CAPACITY: u32 = 256;
/// 一条光源侧采样记录的字节数：命中点位置 / 法线 / 反照率 / 杂项（距离、1/pdf、灯号、标记）。
pub const GI_LIGHT_SAMPLE_SIZE: u64 = 64;
const _: () = assert!(
    GI_LIGHT_SAMPLE_SIZE == LIGHT_RECORD_SIZE,
    "光源紧凑表沿用 LightRecord 的 64B 步长"
);

/// 自发光三角形表上限（超限截断，`counters[14]` 仍会记到超限值，便于读数发现）。
pub const GI_EMISSIVE_CAPACITY: u32 = 32768;
/// 自发光三角形总数在 `counters` 里的字数下标（增量帧要保留它，见
/// `clear_counters_keep_emissive`）。
pub const GI_EMISSIVE_COUNTER_WORD: usize = 14;

/// 自发光区间记录的字节数：base(表内起始下标) / count(有效三角形数) / 预留 2 字。
pub const GI_EMISSIVE_SPAN_SIZE: u64 = 16;
/// 场景增量重估时一次最多带几个脏物体包围球；与 emissive_build 的变更槽容量同值
/// （两者的输入是同一张"模型脏槽"清单，超容量时一起退全量）。
pub const GI_PATCH_DIRTY_CAPACITY: u32 = 12;
/// 一个脏物体包围球的字节数：xyz = 世界中心；w = 半径（含补边）。
pub const GI_PATCH_DIRTY_SIZE: u64 = 16;
/// 一条自发光三角形记录的字节数：p0(+面积) / e1 / e2 / 自发光辐亮度。
pub const GI_EMISSIVE_TRIANGLE_SIZE: u64 = 64;
/// 每帧 bounce 分配请求的上限（超限丢弃，`counters[11]` 仍记到超限值）。
pub const GI_BOUNCE_REQUEST_CAPACITY: u32 = 4096;
/// 一条 bounce 分配请求的字节数：cell / 命中点位置 / 命中点法线。
pub const GI_BOUNCE_REQUEST_SIZE: u64 = 48;

pub const GI_COUNTER_WORDS: usize = 16;
pub const GI_COUNTERS_SIZE: u64 = GI_COUNTER_WORDS as u64 * 4;

/// 固定容量的 ring、每帧槽参数/计数/光源/自发光/请求表；滤波表已归 patch 分类。
const fn misc_table_bytes() -> u64 {
    let per_frame = GI_COUNTERS_SIZE
        + GI_UBO_SIZE
        + GI_LIGHT_CAPACITY as u64 * GI_LIGHT_SAMPLE_SIZE * 2
        + GI_EMISSIVE_CAPACITY as u64 * GI_EMISSIVE_TRIANGLE_SIZE
        + GI_BOUNCE_REQUEST_CAPACITY as u64 * GI_BOUNCE_REQUEST_SIZE;
    RING_CONFIG_SIZE + per_frame * MAX_FRAMES_IN_FLIGHT as u64
}

/// ring 配置字索引。
pub const RING_FLIP: usize = 0;
pub const RING_ACTIVE: usize = 1;
pub const RING_WATERMARK: usize = 2;
/// 两份 RingConfig 的起始字（每份 start / count / scan / pad）。
pub const RING_CONFIGS: usize = 4;

/// 每帧计数器索引（宿主每帧清本槽，GPU 累加，`gi_stats` 读）。
pub const COUNTER_ALLOC: usize = 0;
pub const COUNTER_FAILED: usize = 1;
pub const COUNTER_FREED: usize = 2;
pub const COUNTER_DEFRAG_MOVED: usize = 3;
/// 覆盖视图（形态 A）本帧统计：空洞像素数 / 位置偏离超阈值像素数 / 有 patch 像素数。
pub const COUNTER_VIEW_HOLES: usize = 4;
pub const COUNTER_VIEW_DEVIATION: usize = 5;
pub const COUNTER_VIEW_COVERED: usize = 6;
/// 估计计数（8 号留空，9 号起）：发出的射线数。
pub const COUNTER_EST_RAYS: usize = 9;
/// 命中射线条数。
pub const COUNTER_EST_HITS: usize = 10;
/// bounce 分配请求条数。
pub const COUNTER_EST_BOUNCE_REQUESTS: usize = 11;
/// 本帧参与估计的 patch 数。
pub const COUNTER_EST_PATCHES: usize = 12;
/// 本帧样本总数（含预热倍率），用于读数换算平均样本档。
pub const COUNTER_EST_SAMPLES: usize = 13;
/// 本帧自发光三角形条数（超过 [`GI_EMISSIVE_CAPACITY`] 时是超限值）。
pub const COUNTER_EMISSIVE_TRIANGLES: usize = 14;
/// 多跳自查询命中缓存（找到 patch）的次数。
pub const COUNTER_EST_BOUNCE_HITS: usize = 8;
/// 多跳自查询落空（该 cell 无 patch）的次数——桶错位率的读数代理。
pub const COUNTER_EST_BOUNCE_MISSES: usize = 15;
/// 本帧新 patch 里"用上一帧屏幕辐照度播种成功"的条数（接受率 = 它 / [`COUNTER_ALLOC`]）。
/// 16 个槽里只有 7 号还空着（12/13 已被 patch 数与样本数占用）。
pub const COUNTER_SEED_ACCEPT: usize = 7;

/// 每帧 GI UBO 的宿主侧数据（`draw_frame` 组装，[`pack_surface_cache_uniforms`] 打包）。
pub struct SurfaceCacheUniformsData {
    /// 上一帧 view_proj（种子重投影用：新 patch 反查上一帧屏幕格）。
    pub prev_view_proj: Mat4,
    /// Volume 焦点（主相机世界位置）。
    pub target_pos: Vec3,
    pub voxel_min: f32,
    pub res: u32,
    pub cascades: u32,
    pub capacity: u32,
    /// 各级整数体素偏移（超出级联数的项保持 0）。
    pub cascade_offsets: [IVec3; MAX_CASCADES],
    /// 本帧整理的波数。
    pub defrag_waves: u32,
    /// 法线来源：0 平面 / 1 着色。
    pub normal_source: u32,
    /// 播种开关位域：bit0 = 分配/种子总开关（0 = 只回收不播种，BRP A/B 用），
    /// bit1 = 新 patch 用上一帧屏幕辐照度播种。
    pub seed_enabled: u32,
    /// 是否真正申请 bounce patch（与 `multi_bounce` 读多跳解耦）。
    pub bounce_alloc: u32,
    pub frame_index: u32,
    /// 淘汰年龄门限（帧）。
    pub evict_age: u32,
    pub bounce_enabled: u32,
    pub update_max: u32,
    /// 每 patch 每帧样本档（预算换算后的实际值，宿主写）。
    pub samples: u32,
    /// 预热倍率（`update_count == 0 && rank == 0` 的 patch 用 `samples × warmup` 条）。
    pub warmup: u32,
    /// 多跳开关（命中点查缓存读上一帧）。
    pub multi_bounce: u32,
    /// 光源侧采样清单长度（每帧条数）。
    pub light_samples: u32,
    /// 方差引导时域混合的短时滞后（0.75～0.95）。
    pub short_hysteresis: f32,
    /// 自发光三角形强度倍数。
    pub emissive_intensity: f32,
    /// 光源紧凑表里活灯的条数（estimation 的 `reciprocalDensity` 用它）。
    pub light_count: u32,
    /// 本帧光源侧采样清单的条数（0 = 不做重连接取样）。
    pub light_sample_count: u32,
    /// 帧稀释步长（1 = 不稀释；N > 1 时只有 `patch_hash % N == frame % N` 的 patch
    /// 本帧参与估计）。
    pub estimation_stride: u32,
    /// 预算换算用的活跃 patch 数（读数对账用：与 ring 水位同源）。
    pub estimation_active: u32,
    /// 场景增量重估（11.8.7 第 2 项）：x = 开关（1 = 只重估脏盒邻域）；
    /// y = 收敛门限（`update_count ≥ 它`且不在邻域的 patch 跳过）；z = 脏盒条数
    /// （≤ [`GI_PATCH_DIRTY_CAPACITY`]，条数取自 `b17`）；w 保留。
    pub scene_gate: [u32; 4],
}

/// [`SurfaceCacheUniformsData`] 的 WGSL uniform 布局镜像：静态断言钉偏移。
#[repr(C)]
struct SurfaceCacheUniformsLayout {
    prev_view_proj: [f32; 16],
    target_pos: [f32; 4],
    volume: [f32; 4],
    cascade_offsets: [[i32; 4]; MAX_CASCADES],
    ring: [u32; 4],
    frame: [u32; 4],
    estimation: [u32; 4],
    estimation_f: [f32; 4],
    estimation_l: [u32; 4],
    scene_gate: [u32; 4],
}

const _: () = {
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, prev_view_proj) == 0);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, target_pos) == 64);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, volume) == 80);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, cascade_offsets) == 96);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, ring) == 224);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, frame) == 240);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, estimation) == 256);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, estimation_f) == 272);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, estimation_l) == 288);
    assert!(std::mem::offset_of!(SurfaceCacheUniformsLayout, scene_gate) == 304);
    assert!(std::mem::size_of::<SurfaceCacheUniformsLayout>() == GI_UBO_SIZE as usize);
};

/// [`SurfaceCacheUniformsData`] → 320B uniform 字节。
#[must_use]
pub fn pack_surface_cache_uniforms(d: &SurfaceCacheUniformsData) -> [u8; GI_UBO_SIZE as usize] {
    let mut out = [0u8; GI_UBO_SIZE as usize];
    put_mat4(&mut out, 0, &d.prev_view_proj);
    put_vec4(
        &mut out,
        64,
        &[d.target_pos.x, d.target_pos.y, d.target_pos.z, 0.0],
    );
    put_vec4(
        &mut out,
        80,
        &[
            d.voxel_min,
            d.res as f32,
            d.cascades as f32,
            d.capacity as f32,
        ],
    );
    for (i, offset) in d.cascade_offsets.iter().enumerate() {
        let base = 96 + i * 16;
        put_u32(&mut out, base, offset.x as u32);
        put_u32(&mut out, base + 4, offset.y as u32);
        put_u32(&mut out, base + 8, offset.z as u32);
    }
    put_u32(&mut out, 224, d.defrag_waves);
    put_u32(&mut out, 228, d.normal_source);
    put_u32(&mut out, 232, d.seed_enabled);
    // ring.w 必须打包真实值：留成写死的 0 会让 `can_allocate` 恒假、bounce patch 不被申请
    //（多跳只剩"读"，且 97% 读不到）——字段与打包必须同进同出。
    put_u32(&mut out, 236, d.bounce_alloc);
    put_u32(&mut out, 240, d.frame_index);
    put_u32(&mut out, 244, d.evict_age);
    put_u32(&mut out, 248, d.bounce_enabled);
    put_u32(&mut out, 252, d.update_max);
    put_u32(&mut out, 256, d.samples);
    put_u32(&mut out, 260, d.warmup);
    put_u32(&mut out, 264, d.multi_bounce);
    put_u32(&mut out, 268, d.light_samples);
    put_f32(&mut out, 272, d.short_hysteresis);
    put_f32(&mut out, 276, d.emissive_intensity);
    put_f32(&mut out, 280, 0.0);
    put_f32(&mut out, 284, 0.0);
    put_u32(&mut out, 288, d.light_count);
    put_u32(&mut out, 292, d.light_sample_count);
    put_u32(&mut out, 296, d.estimation_stride);
    put_u32(&mut out, 300, d.estimation_active);
    put_u32(&mut out, 304, d.scene_gate[0]);
    put_u32(&mut out, 308, d.scene_gate[1]);
    put_u32(&mut out, 312, d.scene_gate[2]);
    put_u32(&mut out, 316, d.scene_gate[3]);
    out
}

/// Host-side provenance of the last submitted GI pass set (not a GPU completion token).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SubmittedGiFrame {
    pub slot: usize,
    pub frame_index: u32,
    pub normal_source: u32,
    pub has_estimation: bool,
    pub has_scgi: bool,
    pub extent: [u32; 2],
}

fn gi_frame_after_submission(frame: SubmittedGiFrame, has_gi: bool) -> Option<SubmittedGiFrame> {
    has_gi.then_some(frame)
}

/// 默认种子 UBO（identity 矩阵、零体积参数）：首帧写入前被读到也是确定值。
fn identity_uniforms() -> SurfaceCacheUniformsData {
    SurfaceCacheUniformsData {
        prev_view_proj: Mat4::IDENTITY,
        target_pos: Vec3::ZERO,
        voxel_min: 0.5,
        res: 32,
        cascades: 4,
        capacity: 65_536,
        cascade_offsets: [IVec3::ZERO; MAX_CASCADES],
        defrag_waves: 2,
        normal_source: 0,
        seed_enabled: 3,
        bounce_alloc: 0,
        frame_index: 0,
        evict_age: 240,
        bounce_enabled: 0,
        update_max: 32,
        samples: 2,
        warmup: 4,
        multi_bounce: 1,
        light_samples: 128,
        short_hysteresis: 0.85,
        emissive_intensity: 1.0,
        light_count: 0,
        light_sample_count: 0,
        estimation_stride: 1,
        estimation_active: 0,
        // 默认关：只有增量帧的 `prepare_gi` 打开它（脏盒条数也是那时候才知道）。
        scene_gate: [0, 0, 0, 0],
    }
}

/// 显存读数（BRP 出账）。
#[derive(Clone, Copy, Debug, Default)]
pub struct SurfaceCacheMemory {
    pub cell_bytes: u64,
    pub patch_bytes: u64,
    pub misc_bytes: u64,
}

impl SurfaceCacheMemory {
    #[must_use]
    pub fn total(&self) -> u64 {
        self.cell_bytes + self.patch_bytes + self.misc_bytes
    }
}

/// GI 集布局的持有者（进程级）：布局被管线 layout 引用，必须在管线整个生命周期内存活；
/// 表重建（改 Volume 规格）只换 buffer 与描述符集，**不换布局**——否则已建管线的
/// pipeline layout 会引用被销毁的 set layout（VUID-vkCmdBindPipeline-pipeline-parameter）。
#[derive(bevy::prelude::Resource)]
pub struct GiSetLayout {
    device: Device,
    layout: vk::DescriptorSetLayout,
}

impl GiSetLayout {
    /// # Errors
    /// 布局创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        Ok(Self {
            device: ctx.device.clone(),
            layout: GI_SET_DESC.create(&ctx.device)?,
        })
    }

    #[must_use]
    pub fn raw(&self) -> vk::DescriptorSetLayout {
        self.layout
    }

    /// 登记给管线组装。
    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&GI_SET_DESC, self.layout)
    }
}

impl Drop for GiSetLayout {
    fn drop(&mut self) {
        // 不等 GPU：拆除序由 init 链保证（管线与表先拆）
        unsafe { self.device.destroy_descriptor_set_layout(self.layout, None) };
    }
}

/// 表面缓存常驻表与描述符集（进程级）。
#[derive(bevy::prelude::Resource)]
pub struct SurfaceCacheTable {
    device: Device,
    config: SurfaceCacheConfig,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    ubos: FrameRings,
    /// 用法 II-2（GPU 槽生命周期）：cell→patch 双向表之一。
    cell_patch: ResidentBuffer,
    /// 用法 II-3（GPU 纪元标签）：cell 分配标记。
    cell_marks: ResidentBuffer,
    /// 用法 II-2（GPU 槽生命周期）：patch 几何表。
    patch_geometry: ResidentBuffer,
    /// 用法 II-4（帧奇偶乒乓）：估计辐照度双份，GPU 按 `frame&1` 写一份、读另一份。
    patch_irradiance: FrameParity,
    /// 用法 II-5（每帧固定重写）：空间滤波输出（`b14`），供时域滤波与屏幕
    /// 查表读。
    filtered_irradiance0: ResidentBuffer,
    /// 用法 II-5（每帧固定重写）：时域滤波输出（`b15`），屏幕查表读这一份。
    filtered_irradiance1: ResidentBuffer,
    /// 用法 II-2（GPU 槽生命周期）：patch 统计表。
    patch_statistics: ResidentBuffer,
    /// 用法 II-2（GPU 槽生命周期）：patch→cell 反向指针表。
    patch_cell: ResidentBuffer,
    /// 用法 II-1（GPU 原子环形游标）：ring 配置 `atomicAdd` 领槽。
    ring: ResidentBuffer,
    counters: FrameRings,
    /// 光源紧凑表（每帧槽一份，宿主写活灯记录，`b10`）。
    gi_lights: FrameRings,
    /// 光源侧采样清单（每帧槽一份，compute 写、estimation 读，`b11`）。
    light_samples: FrameRings,
    /// 自发光三角形表（每帧槽一份，每帧重建，`b12`）。
    emissive_triangles: FrameRings,
    /// 自发光对象区间表（每帧槽一份，与 `emissive_triangles` 同槽配对，`b16`）：
    /// 对象槽下标 → (base, valid_count)。全量重建时整体刷新；只场景变档按它原地覆盖。
    emissive_spans: FrameRings,
    /// 脏物体包围球（每帧槽一份，`b17`）：emissive_build 的增量帧写下，estimation 读它
    /// 判定"这条 patch 要不要重估"（11.8.7 第 2 项）。全量帧不写、`scene_gate.x = 0`
    /// 让 estimation 忽略它。
    patch_dirty: FrameRings,
    /// bounce 分配请求表（每帧槽一份，`b13`）。
    bounce_requests: FrameRings,
    /// 帧尝试失败/让路时清空；仅成功提交实际 GI 束后发布。
    submitted_gi: Option<SubmittedGiFrame>,
    prepared_frame_index: [u32; MAX_FRAMES_IN_FLIGHT],
    /// 静态收敛门控的只读快照（11.8）：`draw_frame` 每帧推完状态机就写进来，
    /// 供 BRP `gi_stats.gate` 读。**只读镜像**，判据本体在 `GiFrameLocal`（`Local` 对
    /// BRP 不可见）——放常驻表是因为它已经是 GI 读数的既有出口，不必新开资源。
    gate: GiGateSnapshot,
    /// 自发光表重建的模式累计（11.8.7 验收读数）：全量帧 vs 增量帧各走了多少次、
    /// 最近一帧带几个变更槽。放常驻表是为了从既有 `gi_stats` 出口读，不必新开资源。
    emissive_build: GiEmissiveBuildStat,
    memory: SurfaceCacheMemory,
}

/// 自发光表重建模式的累计读数（11.8.7）。
#[derive(Clone, Copy, Debug, Default)]
pub struct GiEmissiveBuildStat {
    /// 最近一帧是增量（只重写变更槽）还是全量（整表重扫）。
    pub incremental: bool,
    /// 最近一帧的变更槽数（全量帧为 0）。
    pub changed: u32,
    /// 累计全量重建帧数。
    pub full_frames: u64,
    /// 累计增量重建帧数。
    pub incremental_frames: u64,
}

impl GiEmissiveBuildStat {
    /// 记一帧重建（`changed` 空 = 全量）。
    pub fn note(&mut self, changed: u32) {
        self.incremental = changed > 0;
        self.changed = changed;
        if changed > 0 {
            self.incremental_frames += 1;
        } else {
            self.full_frames += 1;
        }
    }
}

impl Table for SurfaceCacheTable {
    const DESC: &'static SetLayoutDesc = &GI_SET_DESC;
}

impl SurfaceCacheTable {
    /// 门控快照的只读访问（BRP `gi_stats.gate` 用；判定线⑧）。
    #[must_use]
    pub fn gate(&self) -> GiGateSnapshot {
        self.gate
    }

    /// 读自发光表重建模式的累计读数（11.8.7）。
    #[must_use]
    pub fn emissive_build_stat(&self) -> GiEmissiveBuildStat {
        self.emissive_build
    }

    /// 记一帧自发光表重建的模式（`prepare_gi` 组装重建束时调用；GI 关的帧不记）。
    pub fn note_emissive_build(&mut self, changed: u32) {
        self.emissive_build.note(changed);
    }

    /// 发布本帧门控快照（`draw_frame` 推完状态机后调用）。
    pub fn publish_gate(&mut self, snapshot: GiGateSnapshot) {
        self.gate = snapshot;
    }

    /// 按规格建全部表：一次写满初值（INVALID / 0），建 UBO 与两帧槽描述符集。
    /// `layout` 由 [`GiSetLayout`] 持有（表重建不换布局）。
    ///
    /// # Errors
    /// 规格非法、buffer/UBO/描述符集创建或初值写入失败。
    pub fn new(
        ctx: &Context,
        config: SurfaceCacheConfig,
        layout: vk::DescriptorSetLayout,
    ) -> Result<Self> {
        let problems = config.problems();
        if !problems.is_empty() {
            return Err(VulkanError::Init(format!(
                "表面缓存规格非法：{}",
                problems.join("；")
            )));
        }
        let device = &ctx.device;
        let contract = ctx.memory_contract();
        let cell_bytes = config.cell_count() * 4;
        let capacity = u64::from(config.capacity);
        let patch_bytes = patch_table_bytes(capacity);

        let started = Instant::now();
        let irradiance_bytes = capacity * PATCH_IRRADIANCE_SIZE;
        let mut cell_patch = ResidentBuffer::create(
            device,
            contract,
            cell_bytes,
            BufferRole::Storage,
            ResidentUsage::GpuSlotLifecycle,
        )?;
        let mut cell_marks = ResidentBuffer::create(
            device,
            contract,
            cell_bytes,
            BufferRole::Storage,
            ResidentUsage::GpuEpochTag,
        )?;
        let mut patch_geometry = ResidentBuffer::create(
            device,
            contract,
            capacity * PATCH_GEOMETRY_SIZE,
            BufferRole::Storage,
            ResidentUsage::GpuSlotLifecycle,
        )?;
        let mut patch_irradiance =
            FrameParity::new(device, contract, irradiance_bytes, BufferRole::Storage)?;
        // 滤波表：与 patch 辐照度同尺寸各一份（65536 × 64B = 4 MiB ×2）
        let mut filtered_irradiance0 = ResidentBuffer::create(
            device,
            contract,
            irradiance_bytes,
            BufferRole::Storage,
            ResidentUsage::GpuFrameRewrite,
        )?;
        let mut filtered_irradiance1 = ResidentBuffer::create(
            device,
            contract,
            irradiance_bytes,
            BufferRole::Storage,
            ResidentUsage::GpuFrameRewrite,
        )?;
        let mut patch_statistics = ResidentBuffer::create(
            device,
            contract,
            capacity * PATCH_STATISTICS_SIZE,
            BufferRole::Storage,
            ResidentUsage::GpuSlotLifecycle,
        )?;
        let mut patch_cell = ResidentBuffer::create(
            device,
            contract,
            capacity * 4,
            BufferRole::Storage,
            ResidentUsage::GpuSlotLifecycle,
        )?;
        let mut ring = ResidentBuffer::create(
            device,
            contract,
            RING_CONFIG_SIZE,
            BufferRole::Storage,
            ResidentUsage::GpuRingCursor,
        )?;

        // 一次性写满：cell 双表 INVALID、marks / patch 表 / ring / 计数全 0
        let invalid = vec![0xFFu8; cell_bytes as usize];
        cell_patch.write_init(0, &invalid)?;
        cell_marks.write_init(0, &vec![0u8; cell_bytes as usize])?;
        patch_geometry.write_init(0, &vec![0u8; (capacity * PATCH_GEOMETRY_SIZE) as usize])?;
        for buffer in patch_irradiance.iter_mut() {
            buffer.write(0, &vec![0u8; irradiance_bytes as usize])?;
        }
        filtered_irradiance0.write_init(0, &vec![0u8; irradiance_bytes as usize])?;
        filtered_irradiance1.write_init(0, &vec![0u8; irradiance_bytes as usize])?;
        patch_statistics.write_init(0, &vec![0u8; (capacity * PATCH_STATISTICS_SIZE) as usize])?;
        patch_cell.write_init(0, &vec![0xFFu8; (capacity * 4) as usize])?;
        ring.write_init(0, &[0u8; RING_CONFIG_SIZE as usize])?;

        let mut ubos = FrameRings::new(device, contract, GI_UBO_SIZE, BufferRole::FrameUniform)?;
        let initial = pack_surface_cache_uniforms(&identity_uniforms());
        for ubo in ubos.iter_mut() {
            ubo.write(0, &initial)?;
        }
        let mut counters =
            FrameRings::new(device, contract, GI_COUNTERS_SIZE, BufferRole::Storage)?;
        for buffer in counters.iter_mut() {
            buffer.write(0, &[0u8; GI_COUNTERS_SIZE as usize])?;
        }
        // 光源紧凑表与光源侧采样清单（各 2 槽 × 256 条 × 64B = 16 KiB/槽）
        let light_bytes = u64::from(GI_LIGHT_CAPACITY) * GI_LIGHT_SAMPLE_SIZE;
        let mut gi_lights = FrameRings::new(device, contract, light_bytes, BufferRole::Storage)?;
        let mut light_samples =
            FrameRings::new(device, contract, light_bytes, BufferRole::Storage)?;
        for buffer in gi_lights.iter_mut() {
            buffer.write(0, &vec![0u8; light_bytes as usize])?;
        }
        for buffer in light_samples.iter_mut() {
            buffer.write(0, &vec![0u8; light_bytes as usize])?;
        }
        // 自发光三角形表（2 槽 × 32768 条 × 64B = 2 MiB/槽）
        let emissive_bytes = u64::from(GI_EMISSIVE_CAPACITY) * GI_EMISSIVE_TRIANGLE_SIZE;
        let mut emissive_triangles =
            FrameRings::new(device, contract, emissive_bytes, BufferRole::Storage)?;
        for buffer in emissive_triangles.iter_mut() {
            buffer.write(0, &vec![0u8; emissive_bytes as usize])?;
        }
        // 自发光对象区间表（2 槽 × 对象表容量 × 16B = 2 MiB/槽）：与自发光三角形表
        // 同槽配对，因为两张表的装填顺序（原子加）逐槽独立，区间只在本槽内成立。
        let span_bytes = u64::from(OBJECT_TABLE_CAPACITY) * GI_EMISSIVE_SPAN_SIZE;
        let mut emissive_spans =
            FrameRings::new(device, contract, span_bytes, BufferRole::Storage)?;
        for buffer in emissive_spans.iter_mut() {
            buffer.write(0, &vec![0u8; span_bytes as usize])?;
        }
        // 脏物体包围球（2 槽 × 12 条 × 16B = 192 B/槽）：只有增量帧写，全量帧不读。
        let dirty_bytes = u64::from(GI_PATCH_DIRTY_CAPACITY) * GI_PATCH_DIRTY_SIZE;
        let mut patch_dirty =
            FrameRings::new(device, contract, dirty_bytes, BufferRole::Storage)?;
        for buffer in patch_dirty.iter_mut() {
            buffer.write(0, &vec![0u8; dirty_bytes as usize])?;
        }
        // bounce 分配请求表（2 槽 × 4096 条 × 48B = 192 KiB/槽）
        let request_bytes = u64::from(GI_BOUNCE_REQUEST_CAPACITY) * GI_BOUNCE_REQUEST_SIZE;
        let mut bounce_requests =
            FrameRings::new(device, contract, request_bytes, BufferRole::Storage)?;
        for buffer in bounce_requests.iter_mut() {
            buffer.write(0, &vec![0u8; request_bytes as usize])?;
        }
        let init_millis = started.elapsed().as_secs_f32() * 1000.0;

        let mut this = Self {
            device: ctx.device.clone(),
            config,
            layout,
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            ubos,
            cell_patch,
            cell_marks,
            patch_geometry,
            patch_irradiance,
            filtered_irradiance0,
            filtered_irradiance1,
            patch_statistics,
            patch_cell,
            ring,
            counters,
            gi_lights,
            light_samples,
            emissive_triangles,
            emissive_spans,
            patch_dirty,
            bounce_requests,
            submitted_gi: None,
            prepared_frame_index: [0; MAX_FRAMES_IN_FLIGHT],
            gate: GiGateSnapshot::default(),
            emissive_build: GiEmissiveBuildStat::default(),
            memory: SurfaceCacheMemory {
                cell_bytes: cell_bytes * 2,
                patch_bytes,
                misc_bytes: misc_table_bytes(),
            },
        };
        this.build_sets(ctx)?;
        info!(
            "表面缓存表就绪: cell 双表 {:.1} MiB ×2 + patch {:.1} MiB（池 {}）+ ring/计数（初值写 {:.1} ms）",
            cell_bytes as f64 / (1024.0 * 1024.0),
            patch_bytes as f64 / (1024.0 * 1024.0),
            this.config.capacity,
            init_millis,
        );
        Ok(this)
    }

    fn build_sets(&mut self, ctx: &Context) -> Result<()> {
        let device = &ctx.device;
        let slots = MAX_FRAMES_IN_FLIGHT as u32;
        let pool_sizes = GI_SET_DESC.pool_sizes_vec(slots);
        self.pool = unsafe {
            device
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(slots)
                        .pool_sizes(&pool_sizes),
                    None,
                )
                .inspect_err(|_| device.destroy_descriptor_set_layout(self.layout, None))?
        };
        let layouts = vec![self.layout; MAX_FRAMES_IN_FLIGHT];
        self.sets = match unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(&layouts),
            )
        } {
            Ok(sets) => sets,
            Err(e) => {
                unsafe { device.destroy_descriptor_pool(self.pool, None) };
                self.pool = vk::DescriptorPool::null();
                return Err(e.into());
            }
        };
        for (frame, set) in self.sets.iter().enumerate() {
            let mut writer = DescriptorWriter::new(&GI_SET_DESC, *set);
            writer
                .buffer(0, self.cell_patch.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(1, self.cell_marks.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(2, self.patch_geometry.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(3, self.patch_irradiance.raw(0), 0, vk::WHOLE_SIZE)
                .buffer(4, self.patch_irradiance.raw(1), 0, vk::WHOLE_SIZE)
                .buffer(5, self.patch_statistics.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(6, self.patch_cell.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(7, self.ring.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(8, self.counters.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(9, self.ubos.raw(frame), 0, GI_UBO_SIZE)
                .buffer(10, self.gi_lights.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(11, self.light_samples.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(12, self.emissive_triangles.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(13, self.bounce_requests.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(14, self.filtered_irradiance0.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(15, self.filtered_irradiance1.buffer(), 0, vk::WHOLE_SIZE)
                .buffer(16, self.emissive_spans.raw(frame), 0, vk::WHOLE_SIZE)
                .buffer(17, self.patch_dirty.raw(frame), 0, vk::WHOLE_SIZE);
            writer.submit(device)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn config(&self) -> SurfaceCacheConfig {
        self.config
    }

    #[must_use]
    pub fn memory(&self) -> SurfaceCacheMemory {
        self.memory
    }

    /// 成功提交的 GI 槽，不是下一复用槽；帧让路或失败后不允许读旧图。
    /// 仍须等待 GPU，标记不是完成信号。
    #[must_use]
    pub(crate) fn submitted_gi_slot(&self) -> Option<usize> {
        self.submitted_gi.map(|frame| frame.slot)
    }

    #[must_use]
    pub(crate) fn submitted_gi_frame(&self) -> Option<SubmittedGiFrame> {
        self.submitted_gi
    }

    /// 每次帧尝试开始即撤销资格：resize/让路/致命失败不得留下旧资源的有效标记。
    pub(crate) fn invalidate_frame_submission(&mut self) {
        self.submitted_gi = None;
    }

    /// 仅在 queueSubmit 成功后按实际录制束发布；normal_source 必须是本次 push 的值。
    pub(crate) fn mark_frame_submitted(
        &mut self,
        slot: usize,
        has_gi: bool,
        normal_source: u32,
        has_estimation: bool,
        has_scgi: bool,
        extent: vk::Extent2D,
    ) {
        self.submitted_gi = gi_frame_after_submission(
            SubmittedGiFrame {
                slot,
                frame_index: self.prepared_frame_index[slot],
                normal_source,
                has_estimation,
                has_scgi,
                extent: [extent.width, extent.height],
            },
            has_gi,
        );
    }

    /// 第 `frame` 帧槽的 GI 集。
    #[must_use]
    pub fn set(&self, frame: usize) -> DescSet {
        DescSet::new(Self::DESC, self.sets[frame])
    }

    /// 写第 `frame` 帧槽 GI UBO（须在该帧槽 fence 之后）。
    ///
    /// # Errors
    /// 写入失败。
    pub fn write_uniforms(&mut self, frame: usize, data: &SurfaceCacheUniformsData) -> Result<()> {
        let bytes = pack_surface_cache_uniforms(data);
        self.ubos.slot_mut(frame).write(0, &bytes)?;
        self.prepared_frame_index[frame] = data.frame_index;
        Ok(())
    }

    /// 宿主清本槽计数器（wait_for_slot 之后调，上一轮 GPU 已用完本槽）。
    ///
    /// # Errors
    /// 写入失败。
    pub fn clear_counters(&mut self, frame: usize) -> Result<()> {
        self.counters
            .slot_mut(frame)
            .write(0, &[0u8; GI_COUNTERS_SIZE as usize])
    }

    /// 清计数缓冲，但保留 `counters[14]`（自发光三角形总数，11.8.7）。
    ///
    /// 增量帧不重扫整表，`emissive_build` 不会重新累加这个数；必须让它沿用同槽上一次
    /// 全量帧留下的总数，否则 `estimation.wgsl` 读到 0，自发光采样整段消失（灯还亮着，
    /// 但不再照亮任何物体——这种"少了一条光"的画面很难一眼看出是计数被清）。
    pub fn clear_counters_keep_emissive(&mut self, frame: usize) -> Result<()> {
        let mut current = [0u8; GI_COUNTERS_SIZE as usize];
        let buffer = self.counters.slot_mut(frame);
        buffer.read(0, &mut current)?;
        let mut zeros = [0u8; GI_COUNTERS_SIZE as usize];
        zeros[GI_EMISSIVE_COUNTER_WORD * 4..GI_EMISSIVE_COUNTER_WORD * 4 + 4]
            .copy_from_slice(&current[GI_EMISSIVE_COUNTER_WORD * 4..GI_EMISSIVE_COUNTER_WORD * 4 + 4]);
        self.counters.slot_mut(frame).write(0, &zeros)
    }

    /// 第 `frame` 帧槽计数缓冲（BRP 读数）。
    pub fn counters(&mut self, frame: usize) -> &mut GpuBuffer {
        self.counters.slot_mut(frame)
    }

    /// ring 配置（BRP 读数与单元测试）。
    pub fn ring(&mut self) -> &mut ResidentBuffer {
        &mut self.ring
    }

    /// 第 `frame` 帧槽 GI UBO 句柄（BRP 对账）。
    #[must_use]
    pub fn ubo_handle(&self, frame: usize) -> BufferHandle {
        self.ubos.raw(frame)
    }

    /// 第 `frame` 帧槽 GI UBO（BRP 读回解析体积参数与偏移）。
    pub fn ubo(&mut self, frame: usize) -> &mut GpuBuffer {
        self.ubos.slot_mut(frame)
    }

    /// cell→patch 表（BRP census 读回）。
    pub fn cell_patch(&mut self) -> &mut ResidentBuffer {
        &mut self.cell_patch
    }

    /// patch→cell 表。
    pub fn patch_cell(&mut self) -> &mut ResidentBuffer {
        &mut self.patch_cell
    }

    /// patch 几何表。
    pub fn patch_geometry(&mut self) -> &mut ResidentBuffer {
        &mut self.patch_geometry
    }

    /// patch 统计表。
    pub fn patch_statistics(&mut self) -> &mut ResidentBuffer {
        &mut self.patch_statistics
    }

    /// 辐照度第 0 份（ping-pong 的 A；估计写 `frame&1` 选中的那一份）。
    pub fn patch_irradiance0(&mut self) -> &mut GpuBuffer {
        self.patch_irradiance.buffer_mut(0)
    }

    /// 辐照度第 1 份（ping-pong 的 B）。
    pub fn patch_irradiance1(&mut self) -> &mut GpuBuffer {
        self.patch_irradiance.buffer_mut(1)
    }

    /// 空间滤波输出表（BRP 在 GPU 排空后读回）。
    pub fn filtered_irradiance0(&mut self) -> &mut ResidentBuffer {
        &mut self.filtered_irradiance0
    }

    /// 时域滤波输出表（BRP 在 GPU 排空后读回）。
    pub fn filtered_irradiance1(&mut self) -> &mut ResidentBuffer {
        &mut self.filtered_irradiance1
    }

    /// 第 `slot` 帧槽的光源紧凑表。
    pub fn gi_lights(&mut self, slot: usize) -> &mut GpuBuffer {
        self.gi_lights.slot_mut(slot)
    }

    /// 把活灯记录按紧凑顺序写进本帧槽（多余槽位写 0 = 死灯）。
    ///
    /// # Errors
    /// 灯数超过 [`GI_LIGHT_CAPACITY`] 或写入失败。
    pub fn write_gi_lights(&mut self, slot: usize, lights: &[LightRecord]) -> Result<()> {
        if lights.len() > GI_LIGHT_CAPACITY as usize {
            return Err(VulkanError::Init(format!(
                "光源紧凑表超出容量：{} > {}",
                lights.len(),
                GI_LIGHT_CAPACITY
            )));
        }
        let mut bytes = vec![0u8; (u64::from(GI_LIGHT_CAPACITY) * GI_LIGHT_SAMPLE_SIZE) as usize];
        for (i, record) in lights.iter().enumerate() {
            let base = i * GI_LIGHT_SAMPLE_SIZE as usize;
            bytes[base..base + LIGHT_RECORD_SIZE as usize].copy_from_slice(&record.pack());
        }
        self.gi_lights.slot_mut(slot).write(0, &bytes)
    }

    /// 第 `slot` 帧槽的光源侧采样清单（诊断读数用）。
    pub fn light_samples(&mut self, slot: usize) -> &mut GpuBuffer {
        self.light_samples.slot_mut(slot)
    }

    /// 第 `slot` 帧槽的自发光三角形表（诊断读数用）。
    /// 自发光对象区间表（11.8.7 增量表；与自发光三角形表同槽配对）。
    #[must_use]
    pub fn emissive_spans(&self, slot: usize) -> &GpuBuffer {
        self.emissive_spans.slot(slot)
    }

    /// 脏物体包围球（11.8.7 第 2 项）：增量帧由 emissive_build 写、estimation 读，
    /// 也供 BRP `gi_stats` 读出本次判定的输入。
    #[must_use]
    pub fn patch_dirty(&self, slot: usize) -> &GpuBuffer {
        self.patch_dirty.slot(slot)
    }

    /// 自发光三角形表（可写：全量重建/增量覆盖都写它）。
    #[must_use]
    pub fn emissive_triangles(&mut self, slot: usize) -> &mut GpuBuffer {
        self.emissive_triangles.slot_mut(slot)
    }

    /// 第 `slot` 帧槽的 bounce 分配请求表（诊断读数用）。
    pub fn bounce_requests(&mut self, slot: usize) -> &mut GpuBuffer {
        self.bounce_requests.slot_mut(slot)
    }
}

impl Drop for SurfaceCacheTable {
    fn drop(&mut self) {
        // 不等 GPU：重建前调用方已 device_wait_idle，退出排空由 teardown 先行。
        // 布局不归本结构（见 GiSetLayout），只拆 pool（连带释放集）。
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submitted_gi_marker_tracks_actual_graphics_submission() {
        let frame = SubmittedGiFrame {
            slot: 0,
            frame_index: 12,
            normal_source: 0,
            has_estimation: true,
            has_scgi: true,
            extent: [1600, 900],
        };
        let mut submitted = gi_frame_after_submission(frame, true);
        assert_eq!(submitted, Some(frame));
        // UI changes do not alter the already submitted normal source.
        let next = SubmittedGiFrame {
            slot: 1,
            frame_index: 13,
            normal_source: 1,
            has_estimation: false,
            has_scgi: false,
            ..frame
        };
        assert_eq!(submitted.unwrap().normal_source, 0);
        submitted = gi_frame_after_submission(next, true);
        assert_eq!(submitted, Some(next));
        assert!(!submitted.unwrap().has_estimation);
        // A skipped/cancelled attempt must clear the previous snapshot too.
        submitted = None;
        assert_eq!(submitted, None);
        submitted = gi_frame_after_submission(frame, false);
        assert_eq!(submitted, None);
        submitted = gi_frame_after_submission(frame, true);
        assert_eq!(submitted, Some(frame));
    }

    #[test]
    fn patch_memory_includes_both_filter_tables() {
        assert_eq!(patch_table_bytes(0), 0);
        assert_eq!(patch_table_bytes(1), 32 + 4 * 64 + 48 + 4);
        assert_eq!(patch_table_bytes(65_536), 22_282_240);
    }

    #[test]
    fn aggregate_memory_counts_filtered_tables_once() {
        let config = SurfaceCacheConfig {
            voxel_min: 0.5,
            res: 32,
            cascades: 4,
            capacity: 65_536,
        };
        let memory = SurfaceCacheMemory {
            cell_bytes: config.cell_count() * 4 * 2,
            patch_bytes: patch_table_bytes(u64::from(config.capacity)),
            misc_bytes: misc_table_bytes(),
        };
        assert_eq!(memory.cell_bytes, 16_777_216);
        assert_eq!(memory.patch_bytes, 22_282_240);
        // 11.8.7：GI UBO 304→320B，两槽共 +32B（`patch_dirty` 表不进 misc 口径，
        // 与未计入的 `emissive_spans` 同属诊断读数的已知低估）。
        assert_eq!(memory.misc_bytes, 4_653_872);
        assert_eq!(memory.total(), 43_713_328);
    }

    /// UBO 打包偏移与字段值逐项对账（跨端布局的宿主侧锚点）。
    #[test]
    fn uniforms_pack_at_documented_offsets() {
        let mut data = identity_uniforms();
        data.cascade_offsets[0] = IVec3::new(-3, 4, 5);
        data.cascade_offsets[3] = IVec3::new(7, -8, 9);
        data.defrag_waves = 2;
        data.normal_source = 1;
        data.seed_enabled = 3;
        data.bounce_alloc = 1;
        data.frame_index = 123;
        data.evict_age = 240;
        data.bounce_enabled = 0;
        data.update_max = 32;
        let bytes = pack_surface_cache_uniforms(&data);
        let word = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        assert_eq!(word(64), 0.0f32.to_bits());
        assert_eq!(word(96), (-3i32) as u32);
        assert_eq!(word(96 + 4), 4);
        assert_eq!(word(96 + 8), 5);
        assert_eq!(word(96 + 3 * 16), 7);
        assert_eq!(word(96 + 3 * 16 + 4), (-8i32) as u32);
        assert_eq!(word(80), 0.5f32.to_bits());
        assert_eq!(word(80 + 4), 32.0f32.to_bits());
        assert_eq!(word(80 + 8), 4.0f32.to_bits());
        assert_eq!(word(80 + 12), 65_536.0f32.to_bits());
        assert_eq!(word(224), 2);
        assert_eq!(word(228), 1);
        assert_eq!(word(232), 3);
        // ring.w = bounce 申请开关：漏写会让 `can_allocate` 恒假。
        assert_eq!(word(236), 1);
        assert_eq!(word(240), 123);
        assert_eq!(word(244), 240);
        assert_eq!(word(252), 32);
    }
}
