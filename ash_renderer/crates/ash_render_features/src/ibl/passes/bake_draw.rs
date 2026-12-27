//! ② 段 IBL 烘焙录制链与纯 `Copy` 录制句柄束（[`IblBakeDraw`]）。
//!
//! 烘焙链（脏帧才录，`ibl_enabled=false` 整段不录）：
//! `sky_capture`（mip0）→ `sh_project`（1024 方向）→ `sh_reduce`（9 系数）→
//! `sh_check`（两条自检）→ `prefilter`（mip1..8，逐级 dispatch）→ `global_probe`
//! （16 组×64 线程采 mip 2 归约写 16 桶 L1）；`brdf_lut` 只在首次生成一次。

use ash::{vk, Device};

use ash_render_core::core::binding::set_layout::DescSet;
use ash_render_core::core::device::barrier::{ImageBarrier, MemoryBarrierDesc};
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};

use super::super::config::IblBakePlan;
use super::super::resources::{
    IblDescriptorSets, IblTargets, CUBE_LAYERS, DFG_LUT_SIZE, IBL_CAPTURE_SET_DESC, IBL_CUBE_MIPS,
    IBL_CUBE_SIZE, IBL_DFG_SET_DESC, IBL_GLOBAL_PROBE_SET_DESC, IBL_MAX_MIP,
    IBL_PREFILTER_SET_DESC, IBL_SH_CHECK_SET_DESC, IBL_SH_PROJECT_SET_DESC,
    IBL_SH_REDUCE_SET_DESC,
};
use super::pipelines::{IblPipelines, PREFILTER_PUSH_SIZE, PREFILTER_SAMPLES};

/// 一帧 IBL 烘焙的纯 `Copy` 录制句柄束（供 [`super::IblBakePass`] 在 `PreCompute` 阶段只读执行）。
#[derive(Clone, Copy)]
pub(crate) struct IblBakeDraw {
    pub(crate) plan: IblBakePlan,
    cube_image: vk::Image,
    dfg_image: vk::Image,
    sh_buffer: vk::Buffer,
    stats_buffer: vk::Buffer,
    probe_buffer: vk::Buffer,
    dfg_set: vk::DescriptorSet,
    capture_set: vk::DescriptorSet,
    project_set: vk::DescriptorSet,
    reduce_set: vk::DescriptorSet,
    check_set: vk::DescriptorSet,
    probe_set: vk::DescriptorSet,
    prefilter_sets: [vk::DescriptorSet; (IBL_CUBE_MIPS - 1) as usize],
    brdf_lut: ComputeHandles,
    capture: ComputeHandles,
    sh_project: ComputeHandles,
    sh_reduce: ComputeHandles,
    sh_check: ComputeHandles,
    global_probe: ComputeHandles,
    prefilter: ComputeHandles,
}

impl IblBakeDraw {
    /// 从当前帧槽与自治资源抽取轻句柄束（零堆分配）。
    #[must_use]
    pub(crate) fn from_parts(
        slot: usize,
        plan: IblBakePlan,
        pipelines: &IblPipelines,
        sets: &IblDescriptorSets,
        targets: &IblTargets,
    ) -> Self {
        Self {
            plan,
            cube_image: targets.cube_image(),
            dfg_image: targets.dfg_image(),
            sh_buffer: targets.sh_buffer().raw(),
            stats_buffer: targets.stats_buffer().raw(),
            probe_buffer: targets.probe_buffer().raw(),
            dfg_set: sets.dfg_set,
            capture_set: sets.capture_sets[slot],
            project_set: sets.project_set,
            reduce_set: sets.reduce_set,
            check_set: sets.check_set,
            probe_set: sets.probe_set,
            prefilter_sets: std::array::from_fn(|i| sets.prefilter_sets[i]),
            brdf_lut: pipelines.brdf_lut.handles(),
            capture: pipelines.capture.handles(),
            sh_project: pipelines.sh_project.handles(),
            sh_reduce: pipelines.sh_reduce.handles(),
            sh_check: pipelines.sh_check.handles(),
            global_probe: pipelines.global_probe.handles(),
            prefilter: pipelines.prefilter.handles(),
        }
    }

    /// ② 段烘焙链核心录制函数（空计划直接返回，零屏障）。
    ///
    /// 布局纪律（同图不同子资源）：初始化和 DFG LUT 各自一次性迁移；捕获链全程
    /// `GENERAL`（写 mip0 / 读 mip0 / 写 mip1..8），链尾一条**全子资源**屏障转
    /// `SHADER_READ_ONLY`。`ibl_enabled=false` 的非初始化帧只留一次 `UNDEFINED` 迁移。
    pub(crate) fn record(&self, device: &Device, cb: vk::CommandBuffer) {
        if self.plan.is_empty() {
            return;
        }
        let color = vk::ImageAspectFlags::COLOR;
        let read_stage =
            vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER;

        unsafe {
            // ---- 首次：布局初始化 + 缓冲清零（一辈子一次）----
            if self.plan.init {
                ImageBarrier::transition(
                    self.cube_image,
                    color,
                    (
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    ),
                    (vk::PipelineStageFlags::TOP_OF_PIPE, read_stage),
                    (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ),
                )
                .with_range(0, IBL_CUBE_MIPS, 0, CUBE_LAYERS)
                .record(device, cb);
                ImageBarrier::transition(
                    self.dfg_image,
                    color,
                    (
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    ),
                    (vk::PipelineStageFlags::TOP_OF_PIPE, read_stage),
                    (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ),
                )
                .record(device, cb);
                device.cmd_fill_buffer(cb, self.sh_buffer, 0, vk::WHOLE_SIZE, 0);
                device.cmd_fill_buffer(cb, self.stats_buffer, 0, vk::WHOLE_SIZE, 0);
                device.cmd_fill_buffer(cb, self.probe_buffer, 0, vk::WHOLE_SIZE, 0);
                MemoryBarrierDesc {
                    src_stage: vk::PipelineStageFlags::TRANSFER,
                    src_access: vk::AccessFlags::TRANSFER_WRITE,
                    dst_stage: read_stage,
                    dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                }
                .record(device, cb);
            }

            // ---- DFG LUT（一次性）：READ_ONLY → GENERAL → dispatch → READ_ONLY ----
            if self.plan.dfg {
                ImageBarrier::transition(
                    self.dfg_image,
                    color,
                    (
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        vk::ImageLayout::GENERAL,
                    ),
                    (read_stage, vk::PipelineStageFlags::COMPUTE_SHADER),
                    (vk::AccessFlags::SHADER_READ, vk::AccessFlags::SHADER_WRITE),
                )
                .record(device, cb);
                self.brdf_lut
                    .bind(device, cb, &[DescSet::new(&IBL_DFG_SET_DESC, self.dfg_set)]);
                let groups = DFG_LUT_SIZE.div_ceil(8);
                device.cmd_dispatch(cb, groups, groups, 1);
                ImageBarrier::transition(
                    self.dfg_image,
                    color,
                    (
                        vk::ImageLayout::GENERAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    ),
                    (vk::PipelineStageFlags::COMPUTE_SHADER, read_stage),
                    (vk::AccessFlags::SHADER_WRITE, vk::AccessFlags::SHADER_READ),
                )
                .record(device, cb);
            }

            if !self.plan.capture {
                return;
            }

            // ---- 捕获链：全子资源进 GENERAL（src 是上一轮的采样读，WAR）----
            ImageBarrier::transition(
                self.cube_image,
                color,
                (
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                ),
                (read_stage, vk::PipelineStageFlags::COMPUTE_SHADER),
                (vk::AccessFlags::SHADER_READ, vk::AccessFlags::SHADER_WRITE),
            )
            .with_range(0, IBL_CUBE_MIPS, 0, CUBE_LAYERS)
            .record(device, cb);
            MemoryBarrierDesc {
                src_stage: read_stage,
                src_access: vk::AccessFlags::SHADER_READ,
                dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
                dst_access: vk::AccessFlags::SHADER_WRITE,
            }
            .record(device, cb);

            // 1) 天空 → mip0
            self.capture.bind(
                device,
                cb,
                &[DescSet::new(&IBL_CAPTURE_SET_DESC, self.capture_set)],
            );
            let face_groups = IBL_CUBE_SIZE.div_ceil(8);
            device.cmd_dispatch(cb, face_groups, face_groups, CUBE_LAYERS);

            // 2) mip0 写 → mip0 读
            ImageBarrier::transition(
                self.cube_image,
                color,
                (vk::ImageLayout::GENERAL, vk::ImageLayout::GENERAL),
                (
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                ),
                (vk::AccessFlags::SHADER_WRITE, vk::AccessFlags::SHADER_READ),
            )
            .with_range(0, 1, 0, CUBE_LAYERS)
            .record(device, cb);

            // 3) SH 投影 → 归约 → 自检
            self.sh_project.record(
                device,
                cb,
                &[DescSet::new(&IBL_SH_PROJECT_SET_DESC, self.project_set)],
                &[],
                1,
                Handoff::ComputeRead,
            );
            self.sh_reduce.record(
                device,
                cb,
                &[DescSet::new(&IBL_SH_REDUCE_SET_DESC, self.reduce_set)],
                &[],
                1,
                Handoff::ComputeRead,
            );
            self.sh_check.record(
                device,
                cb,
                &[DescSet::new(&IBL_SH_CHECK_SET_DESC, self.check_set)],
                &[],
                1,
                Handoff::ComputeFragmentRead,
            );

            // 4) GGX 预滤波 mip1..8
            for (index, &samples) in PREFILTER_SAMPLES.iter().enumerate() {
                let mip = index as u32 + 1;
                let size = (IBL_CUBE_SIZE >> mip).max(1);
                let perceptual_roughness = mip as f32 / IBL_MAX_MIP;
                let mut push = [0u8; PREFILTER_PUSH_SIZE as usize];
                push[0..4].copy_from_slice(&perceptual_roughness.to_ne_bytes());
                push[4..8].copy_from_slice(&samples.to_ne_bytes());
                self.prefilter.bind(
                    device,
                    cb,
                    &[DescSet::new(
                        &IBL_PREFILTER_SET_DESC,
                        self.prefilter_sets[index],
                    )],
                );
                device.cmd_push_constants(
                    cb,
                    self.prefilter.layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    &push,
                );
                device.cmd_dispatch(cb, size.div_ceil(8), size.div_ceil(8), CUBE_LAYERS);
            }

            // 5) mip 2 写 → 读屏障后执行 GlobalProbe 16 组×64 线程归约（采预滤波 mip 2 防闪跳）
            ImageBarrier::transition(
                self.cube_image,
                color,
                (vk::ImageLayout::GENERAL, vk::ImageLayout::GENERAL),
                (
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                ),
                (vk::AccessFlags::SHADER_WRITE, vk::AccessFlags::SHADER_READ),
            )
            .with_range(2, 1, 0, CUBE_LAYERS)
            .record(device, cb);
            self.global_probe.record(
                device,
                cb,
                &[DescSet::new(&IBL_GLOBAL_PROBE_SET_DESC, self.probe_set)],
                &[],
                16,
                Handoff::ComputeFragmentRead,
            );

            // 图像全子资源转回 SHADER_READ_ONLY（SH/stats/probe 缓冲读屏障已由上步收口）
            ImageBarrier::transition(
                self.cube_image,
                color,
                (
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                ),
                (vk::PipelineStageFlags::COMPUTE_SHADER, read_stage),
                (vk::AccessFlags::SHADER_WRITE, vk::AccessFlags::SHADER_READ),
            )
            .with_range(0, IBL_CUBE_MIPS, 0, CUBE_LAYERS)
            .record(device, cb);
        }
    }
}
