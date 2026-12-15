//! shadow 资源族与 depth-only 绘制管线及其录制：四张级联深度图、shadow UBO、标记环、命令环、
//! 描述符集。shadow 域的 binding 全收在本 set，不动实例集：b0 UBO、b1..4 级联
//! 深度图（合成采样）、b5 交错标记环（cull 写/host 读）、b6..9 四 cascade 命令环
//! （shadow_build 写/shadow draw 读）。
//!
//! 深度图 = [`DepthTarget`] ×4（reverse-Z，清 0）：近三级联 [`SHADOW_MAP_SIZE`]²、
//! 远级联 [`SHADOW_FAR_MAP_SIZE`]²，不随 swapchain resize 重建（级联覆盖面与屏幕分辨率无关）。
//!
//! UBO/标记/命令环 ×[`MAX_FRAMES_IN_FLIGHT`]，host 读写都在 `wait_for_slot` 之后。

use ash::{vk, Device};
use bevy::log::info;

use crate::common::bytes::put_u32;
use crate::common::error::{Result, VulkanError};
use crate::render::core::device::buffer::{BufferHandle, BufferRole, FrameRings, GpuBuffer};
use crate::render::core::record::graphics::{
    bind_graphics, bind_vertex_index, full_rect, reverse_z_depth_attachment, set_viewport_scissor,
    PipelineRef,
};
use crate::render::passes::shadow::shadow_cascades::{
    SHADOW_CASCADES, SHADOW_FAR_MAP_SIZE, SHADOW_MAP_SIZE, SHADOW_UBO_SIZE,
};
use crate::render::stats::perf_ledger::{FrameMark, TimestampPoint};
use crate::render::{Context, MAX_FRAMES_IN_FLIGHT};

use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use crate::render::core::binding::set_layout::{
    stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc, SetLayouts,
};
use crate::render::core::binding::shader_abi;
use crate::render::core::pipeline::graphics::{create_graphics_pipeline, PipelineHandle};
use crate::render::core::target::depth::{DepthTarget, DEPTH_FORMAT};
use crate::render::resident::tables::bindless_texture_table::BINDLESS_TEXTURE_SET_DESC;
use crate::render::resident::tables::instance_table::{
    INDIRECT_COMMAND_SIZE, INSTANCE_SET_DESC, MARK_SIZE, OBJECT_TABLE_CAPACITY,
};

pub const SHADOW_BINDING_UNIFORM: u32 = 0;
const SHADOW_BINDING_MAP0: u32 = 1;
const SHADOW_BINDING_MARK0: u32 = 5;
const SHADOW_BINDING_CMD0: u32 = 6;
/// MASK 行命令环（b10..b13）：与 b6..9 同形，由 shadow_build 按材质 alpha 模式分流。
const SHADOW_BINDING_MASK_CMD0: u32 = 10;
/// 压缩计数（b14）：8×u32，不透明 c0..3 占前 4 个字、MASK c0 第 5 个字，其余留白。
/// 计数由 shadow_build 原子累加，draw 阶段当 `cmd_draw_indexed_indirect_count` 的 count buffer。
const SHADOW_BINDING_COUNTS: u32 = 14;
/// 计数缓冲字节数（8×u32），也是每帧拷贝到回读镜像的长度。
pub const SHADOW_COUNTS_SIZE: u64 = 32;
/// MASK 族计数在计数缓冲里的字节偏移（第 5 个字）。
pub const SHADOW_MASK_COUNT_OFFSET: u32 = 16;

const _: () = assert!(
    SHADOW_CASCADES == 4,
    "SHADOW_SET_DESC 按 4 级 cascade 逐个列 binding"
);
const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;
/// 级联图的可见阶段：片元（合成）＋ compute（estimation 的低档 PCF）。
const FS_CS: vk::ShaderStageFlags = stages(&[FS, CS]);

/// shadow 集：b0 均匀数据（绘制/合成/剔除都读）/ b1..b4 各级阴影图（合成与
/// estimation 采样）/ b5 剔除标记 / b6..b9 不透明命令环 / b10..b13 MASK 命令环
///（后两类只给 compute）。
pub(crate) static SHADOW_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "shadow",
    &[
        BindingDesc::new(
            SHADOW_BINDING_UNIFORM,
            DescKind::UniformBuffer,
            stages(&[vk::ShaderStageFlags::VERTEX, FS, CS]),
        ),
        BindingDesc::new(SHADOW_BINDING_MAP0, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SHADOW_BINDING_MAP0 + 1, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SHADOW_BINDING_MAP0 + 2, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SHADOW_BINDING_MAP0 + 3, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SHADOW_BINDING_MARK0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 1, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 2, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 3, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 1, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 2, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 3, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_COUNTS, DescKind::StorageBuffer, CS),
    ],
);

/// 一帧 shadow 绘制的录制输入（draw_frame 组装，`record_frame` 消费）。
#[derive(Clone, Copy)]
pub struct ShadowWriteDraw {
    pub pipeline: PipelineRef,
    /// MASK 行专用管线（片元端 alpha 裁切；不透明行继续走无 FS 的 depth-only 管线）。
    pub mask_pipeline: PipelineRef,
    pub instance_set: DescSet,
    /// bindless 纹理表（MASK 裁切采样 base_color；与场景管线同一个集对象）。
    pub bindless_set: DescSet,
    pub views: [vk::ImageView; SHADOW_CASCADES],
    pub commands: [BufferHandle; SHADOW_CASCADES],
    pub mask_commands: [BufferHandle; SHADOW_CASCADES],
    /// 顶点/索引池（indirect 命令引脚定位到池内——与主管线同一池契约）。
    pub vertex_buffer: BufferHandle,
    pub index_buffer: BufferHandle,
    /// 命令条数上界（= 在场行数，CPU 在账信息）。
    pub command_count: u32,
    /// 本帧槽压缩计数缓冲（`draw_indirect_count` 的 count buffer；compact=false 时不读）。
    pub counts: BufferHandle,
    /// 压缩后按 GPU 计数绘制；false = 全量命令回退（设备无 drawIndirectCount）。
    pub compact: bool,
}

/// shadow 资源族（深度图 + UBO + 标记/命令环 + 描述符）。
#[derive(bevy::prelude::Resource)]
pub struct ShadowTargets {
    device: Device,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    /// 固定尺寸级联深度图（不随 resize 重建；生命周期 = 进程级）。
    maps: Vec<DepthTarget>,
    ubos: FrameRings,
    marks: FrameRings,
    /// 每个 cascade 一条帧槽命令环（不透明族）。
    commands: Vec<FrameRings>,
    /// 每个 cascade 一条帧槽命令环（MASK 行族，与不透明环同形、同容量，按材质 alpha 模式分流）。
    mask_commands: Vec<FrameRings>,
    /// 压缩计数（DEVICE_LOCAL，compute 原子写 / draw 读 / 清零与拷贝的源）。
    counts: FrameRings,
    /// 计数回读镜像（host 可见，每帧 build 后从 counts 拷入；shadow_stats 读）。
    counts_readback: FrameRings,
    /// 压缩绘制是否可用（设备 drawIndirectCount）。
    compact: bool,
}

impl ShadowTargets {
    /// 建资源链：4×深度图 → 逐槽 UBO/标记/命令环 → set 布局 → pool + 描述符写入。
    /// 中途失败时已建部分由 Drop 回收。
    ///
    /// # Errors
    /// 深度图/Vulkan 创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        let maps = (0..SHADOW_CASCADES)
            .map(|c| {
                let map_size = if c == SHADOW_CASCADES - 1 {
                    SHADOW_FAR_MAP_SIZE
                } else {
                    SHADOW_MAP_SIZE
                };
                let extent = vk::Extent2D {
                    width: map_size,
                    height: map_size,
                };
                DepthTarget::new(ctx, extent)
                    .map_err(|e| VulkanError::Init(format!("cascade {c} 深度图创建失败: {e}")))
            })
            .collect::<Result<Vec<_>>>()?;
        let sharing = ctx.sharing_families();
        let device = &ctx.device;
        let contract = ctx.memory_contract();
        let capacity = u64::from(OBJECT_TABLE_CAPACITY);
        let mark_size = capacity * SHADOW_CASCADES as u64 * MARK_SIZE;
        let cmd_size = capacity * INDIRECT_COMMAND_SIZE;
        let ubos = FrameRings::with_families(
            device,
            contract,
            u64::from(SHADOW_UBO_SIZE),
            BufferRole::FrameUniform,
            &sharing,
        )?;
        // 标记单份交错（[槽][cascade]）；不透明/MASK 两族命令环按 cascade 各一条帧槽环。
        let marks =
            FrameRings::with_families(device, contract, mark_size, BufferRole::Storage, &sharing)?;
        let counts = FrameRings::with_families(
            device,
            contract,
            SHADOW_COUNTS_SIZE,
            BufferRole::ShadowCounts,
            &sharing,
        )?;
        let counts_readback = FrameRings::with_families(
            device,
            contract,
            SHADOW_COUNTS_SIZE,
            BufferRole::Readback,
            &sharing,
        )?;
        let mut commands = Vec::with_capacity(SHADOW_CASCADES);
        let mut mask_commands = Vec::with_capacity(SHADOW_CASCADES);
        for _ in 0..SHADOW_CASCADES {
            commands.push(FrameRings::with_families(
                device,
                contract,
                cmd_size,
                BufferRole::IndirectCommands,
                &sharing,
            )?);
            mask_commands.push(FrameRings::with_families(
                device,
                contract,
                cmd_size,
                BufferRole::IndirectCommands,
                &sharing,
            )?);
        }
        let mut this = Self {
            device: ctx.device.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            maps,
            ubos,
            marks,
            commands,
            mask_commands,
            counts,
            counts_readback,
            compact: ctx.draw_indirect_count_supported(),
        };
        this.build_descriptors(ctx)?;
        info!(
            "shadow 资源就绪: {SHADOW_CASCADES} 级联 × 近 {SHADOW_MAP_SIZE}² / 远 {SHADOW_FAR_MAP_SIZE}² D32（reverse-Z clear 0）\
             × {} 帧槽（UBO {SHADOW_UBO_SIZE}B / 标记 / 不透明与 MASK 两族命令环 / 压缩计数 {SHADOW_COUNTS_SIZE}B + 回读镜像；drawIndirectCount={}）",
            MAX_FRAMES_IN_FLIGHT,
            this.compact,
        );
        Ok(this)
    }

    /// 描述符后半段：set 布局 → pool → 逐槽写入。
    fn build_descriptors(&mut self, ctx: &Context) -> Result<()> {
        let slots = MAX_FRAMES_IN_FLIGHT;
        let device = &ctx.device;
        self.set_layout = SHADOW_SET_DESC.create(device)?;
        let pool_sizes = SHADOW_SET_DESC.pool_sizes_vec(slots as u32);
        let set_layouts = vec![self.set_layout; slots];
        unsafe {
            self.pool = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(slots as u32)
                    .pool_sizes(&pool_sizes),
                None,
            )?;
            self.sets = device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(&set_layouts),
            )?;
        }
        // 深度图不随帧变，全槽写同一批 view；其余逐槽
        for slot in 0..slots {
            let mut writer = DescriptorWriter::new(&SHADOW_SET_DESC, self.sets[slot]);
            writer.buffer(
                SHADOW_BINDING_UNIFORM,
                self.ubos.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            for (c, map) in self.maps.iter().enumerate() {
                writer.image(
                    SHADOW_BINDING_MAP0 + c as u32,
                    map.view,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                );
            }
            writer.buffer(
                SHADOW_BINDING_MARK0,
                self.marks.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            writer.buffer(
                SHADOW_BINDING_COUNTS,
                self.counts.raw(slot),
                0,
                vk::WHOLE_SIZE,
            );
            for c in 0..SHADOW_CASCADES {
                writer.buffer(
                    SHADOW_BINDING_CMD0 + c as u32,
                    self.commands[c].raw(slot),
                    0,
                    vk::WHOLE_SIZE,
                );
                writer.buffer(
                    SHADOW_BINDING_MASK_CMD0 + c as u32,
                    self.mask_commands[c].raw(slot),
                    0,
                    vk::WHOLE_SIZE,
                );
            }
            writer.submit(device)?;
        }
        Ok(())
    }

    /// shadow set 布局句柄（管线/录制借源，拆除序先于本资源）。
    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        SetLayout::new(&SHADOW_SET_DESC, self.set_layout)
    }

    /// 本帧槽 shadow set。
    #[must_use]
    pub fn frame_set(&self, slot: usize) -> DescSet {
        DescSet::new(&SHADOW_SET_DESC, self.sets[slot])
    }

    /// 本帧槽 shadow UBO（host 写入口）。
    pub fn ubo(&mut self, slot: usize) -> &mut GpuBuffer {
        self.ubos.slot_mut(slot)
    }

    /// 本帧槽交错标记环（host 读写入口，布局 `[槽][cascade]` 4×u32）。
    pub fn mark_mut(&mut self, slot: usize) -> &mut GpuBuffer {
        self.marks.slot_mut(slot)
    }

    /// 本帧槽压缩计数缓冲（DEVICE_LOCAL，draw 的 count buffer）。
    #[must_use]
    pub fn counts(&self, slot: usize) -> BufferHandle {
        self.counts.raw(slot)
    }

    /// 本帧槽计数回读镜像（host 可见，build 后由 GPU 每帧拷贝）。
    #[must_use]
    pub fn counts_readback(&self, slot: usize) -> BufferHandle {
        self.counts_readback.raw(slot)
    }

    /// 本帧槽计数回读镜像的 host 读入口（shadow_stats 用）。
    pub fn counts_readback_mut(&mut self, slot: usize) -> &mut GpuBuffer {
        self.counts_readback.slot_mut(slot)
    }

    /// 设备是否支持按 GPU 计数绘制（false 时命令环走全量回退）。
    #[must_use]
    pub fn compact(&self) -> bool {
        self.compact
    }

    /// 运行期切换命令环压缩路径（同一进程内做画质 A/B 用；调用方须先确认设备支持）。
    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    /// 本帧槽 cascade c 命令环（INDIRECT 用途，shadow draw 读）。
    #[must_use]
    pub fn command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.commands[cascade].raw(slot)
    }

    /// 本帧槽 cascade c 的 MASK 行命令环（INDIRECT 用途，alpha 裁切管线读）。
    #[must_use]
    pub fn mask_command(&self, slot: usize, cascade: usize) -> BufferHandle {
        self.mask_commands[cascade].raw(slot)
    }

    /// 级联深度图视图（录制附件用）。
    #[must_use]
    pub fn map_view(&self, cascade: usize) -> vk::ImageView {
        self.maps[cascade].view
    }

    /// 级联深度图本体（布局屏障用）。
    #[must_use]
    pub fn map_image(&self, cascade: usize) -> vk::Image {
        self.maps[cascade].image
    }
}

impl Drop for ShadowTargets {
    fn drop(&mut self) {
        // new 中途失败时句柄可能是 null，destroy null 是规范允许的 no-op。
        // 深度图/UBO/标记/命令环随字段 Drop，退出排空由 teardown 的 device_wait_idle 先行
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

/// shadow 域两条 depth-only 绘制管线（[instance_set, shadow set] + 4B push = cascade 索引；
/// MASK 管线再加 bindless set）。无色附件，深度 D32 reverse-Z（清 0 + GREATER，与主链同向）。
///
/// 拆两条的原因：alpha 裁切的 `discard` 会关掉 early-Z，且不透明几何也要跑片元着色器。
/// 不透明行继续走无 FS 的旧管线（early-Z 有效），只有 MASK 行走裁切管线。
#[derive(bevy::prelude::Resource)]
pub struct ShadowPipeline {
    depth: PipelineHandle,
    mask: PipelineHandle,
}

/// 4B push：cascade 索引（逐 pass 推一次）。
const SHADOW_PUSH_SIZE: u32 = 4;

pub(crate) static SHADOW_WRITE_PIPELINE: PipelineDesc = PipelineDesc {
    label: "shadow_write",
    shader: &shader_abi::SHADOW_WRITE,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[&INSTANCE_SET_DESC, &SHADOW_SET_DESC],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::VERTEX,
        size: SHADOW_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: Some(DEPTH_FORMAT),
};

pub(crate) static SHADOW_WRITE_MASK_PIPELINE: PipelineDesc = PipelineDesc {
    label: "shadow_write_mask",
    shader: &shader_abi::SHADOW_WRITE_MASK,
    entries: &[c"vs_main", c"fs_main"],
    sets: &[
        &INSTANCE_SET_DESC,
        &SHADOW_SET_DESC,
        &BINDLESS_TEXTURE_SET_DESC,
    ],
    push: Some(PushRange {
        stages: vk::ShaderStageFlags::VERTEX,
        size: SHADOW_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: Some(DEPTH_FORMAT),
};

impl ShadowPipeline {
    /// 建两条管线（shader module → layout → depth-only 管线；失败全有或全无）。
    ///
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 任一创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts) -> Result<Self> {
        let depth = SHADOW_WRITE_PIPELINE.build(ctx, layouts, |layout, stages| {
            Self::create_pipeline(
                &ctx.device,
                layout,
                stages,
                SHADOW_WRITE_PIPELINE.sets,
                false,
            )
        })?;
        let mask = SHADOW_WRITE_MASK_PIPELINE.build(ctx, layouts, |layout, stages| {
            Self::create_pipeline(
                &ctx.device,
                layout,
                stages,
                SHADOW_WRITE_MASK_PIPELINE.sets,
                true,
            )
        })?;
        info!(
            "shadow 管线就绪: depth-only dynamic rendering（D32 reverse-Z GREATER）两条——\
             不透明无 FS（early-Z）+ MASK 片元裁切（pos+uv，bindless），4B push cascade 索引"
        );
        Ok(Self { depth, mask })
    }

    /// 管线状态装配（layout 已建；module 由 [`PipelineDesc::build`] 回收）。
    fn create_pipeline(
        device: &Device,
        layout: vk::PipelineLayout,
        stages: &[vk::PipelineShaderStageCreateInfo<'_>],
        sets: &'static [&'static SetLayoutDesc],
        with_uv: bool,
    ) -> Result<PipelineHandle> {
        // 顶点输入与主管线同一份 32B 交错格式；MASK 管线额外要 UV（裁切采样用）
        let vertex_binding = [vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(crate::render::VERTEX_STRIDE as u32)
            .input_rate(vk::VertexInputRate::VERTEX)];
        let position = vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32B32_SFLOAT)
            .offset(0);
        let uv = vk::VertexInputAttributeDescription::default()
            .location(2)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(24);
        let vertex_attributes: Vec<_> = if with_uv {
            vec![position, uv]
        } else {
            vec![position]
        };
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&vertex_binding)
            .vertex_attribute_descriptions(&vertex_attributes);
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::GREATER)
            .min_depth_bounds(0.0)
            .max_depth_bounds(1.0);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        // 附件格式须等于渲染时的实际附件全集（VUID-08914）：shadow 只有深度
        let mut rendering_info =
            vk::PipelineRenderingCreateInfo::default().depth_attachment_format(DEPTH_FORMAT);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth_stencil)
            .dynamic_state(&dynamic_info)
            .layout(layout)
            .push_next(&mut rendering_info);
        let pipeline = create_graphics_pipeline(device, &info)?;
        Ok(PipelineHandle::new(device, layout, pipeline, sets))
    }

    /// 不透明行管线（帧输入束携带）。
    #[must_use]
    pub(crate) fn rec(&self) -> PipelineRef {
        self.depth.rec()
    }

    /// MASK 行管线（帧输入束携带）。
    #[must_use]
    pub(crate) fn mask_rec(&self) -> PipelineRef {
        self.mask.rec()
    }
}

impl ShadowWriteDraw {
    /// 逐级联一次动态渲染 + 两次 indirect draw（不透明无 FS / MASK 片元裁切；reverse-Z，clear 0）。
    /// 布局屏障由调用方
    /// [`ShadowFrameDraw::record_depth`](super::shadow_frame::ShadowFrameDraw::record_depth) 恒录。
    pub(crate) fn record(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        shadow_set: DescSet,
        mark: &FrameMark<'_>,
    ) {
        unsafe {
            for (c, map_view) in self.views.iter().enumerate() {
                let map_size = if c == SHADOW_CASCADES - 1 {
                    SHADOW_FAR_MAP_SIZE
                } else {
                    SHADOW_MAP_SIZE
                };
                let map_extent = vk::Extent2D {
                    width: map_size,
                    height: map_size,
                };
                let shadow_depth_attachment = reverse_z_depth_attachment(*map_view);
                device.cmd_begin_rendering(
                    cb,
                    &vk::RenderingInfo::default()
                        .render_area(full_rect(map_extent))
                        .layer_count(1)
                        .depth_attachment(&shadow_depth_attachment),
                );
                // 4B push = 级联索引（两条管线 layout 分开，各推一次）
                let mut cascade_push = [0u8; 4];
                put_u32(&mut cascade_push, 0, c as u32);
                // 不透明行：无 FS 的 depth-only 管线（无 discard，early-Z 有效）
                bind_graphics(device, cb, &self.pipeline, &[self.instance_set, shadow_set]);
                bind_vertex_index(
                    device,
                    cb,
                    self.vertex_buffer.raw(),
                    self.index_buffer.raw(),
                );
                set_viewport_scissor(device, cb, map_extent);
                device.cmd_push_constants(
                    cb,
                    self.pipeline.layout,
                    vk::ShaderStageFlags::VERTEX,
                    0,
                    &cascade_push,
                );
                if self.compact {
                    // 压缩态：命令环前 counts[c] 条有效（GPU 本帧原子累加），按 GPU 计数绘制
                    device.cmd_draw_indexed_indirect_count(
                        cb,
                        self.commands[c].raw(),
                        0,
                        self.counts.raw(),
                        u64::from(c as u32) * 4,
                        self.command_count,
                        INDIRECT_COMMAND_SIZE as u32,
                    );
                } else {
                    device.cmd_draw_indexed_indirect(
                        cb,
                        self.commands[c].raw(),
                        0,
                        self.command_count,
                        INDIRECT_COMMAND_SIZE as u32,
                    );
                }
                // MASK 行：片元端按贴图 alpha 裁切。压缩态下 MASK 族只录级联 0
                //（MASK_SHADOW_CASCADES=1，更远级联的命令本就是 0 实例）。
                if !self.compact || c == 0 {
                    bind_graphics(
                        device,
                        cb,
                        &self.mask_pipeline,
                        &[self.instance_set, shadow_set, self.bindless_set],
                    );
                    bind_vertex_index(
                        device,
                        cb,
                        self.vertex_buffer.raw(),
                        self.index_buffer.raw(),
                    );
                    set_viewport_scissor(device, cb, map_extent);
                    device.cmd_push_constants(
                        cb,
                        self.mask_pipeline.layout,
                        vk::ShaderStageFlags::VERTEX,
                        0,
                        &cascade_push,
                    );
                    if self.compact {
                        device.cmd_draw_indexed_indirect_count(
                            cb,
                            self.mask_commands[c].raw(),
                            0,
                            self.counts.raw(),
                            u64::from(SHADOW_MASK_COUNT_OFFSET),
                            self.command_count,
                            INDIRECT_COMMAND_SIZE as u32,
                        );
                    } else {
                        device.cmd_draw_indexed_indirect(
                            cb,
                            self.mask_commands[c].raw(),
                            0,
                            self.command_count,
                            INDIRECT_COMMAND_SIZE as u32,
                        );
                    }
                }
                device.cmd_end_rendering(cb);
                match c {
                    0 => mark.mark(TimestampPoint::ShadowC0),
                    1 => mark.mark(TimestampPoint::ShadowC1),
                    2 => mark.mark(TimestampPoint::ShadowC2),
                    _ => {}
                }
            }
        }
    }
}
