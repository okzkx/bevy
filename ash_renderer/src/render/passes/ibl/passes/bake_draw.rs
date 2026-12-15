//! ② 段 IBL 烘焙录制链与帧录制输入束。
//!
//! 烘焙链（脏帧才录，`ibl_enabled=false` 整段不录）：
//! `sky_capture`（mip0）→ `sh_project`（1024 方向）→ `sh_reduce`（9 系数）→
//! `sh_check`（两条自检）→ `global_probe`（16 桶 L1）→ `prefilter`（mip1..8，逐级
//! dispatch）；`brdf_lut` 只在首次生成一次。

use ash::{vk, Device};

use crate::render::core::binding::set_layout::DescSet;
use crate::render::core::device::barrier::{ImageBarrier, MemoryBarrierDesc};
use crate::render::core::record::compute::Handoff;

use super::super::config::IblBakePlan;
use super::super::ibl_gpu::IblGpu;
use super::super::resources::{
    IblDescriptorSets, IblTargets, CUBE_LAYERS, DFG_LUT_SIZE, IBL_CAPTURE_SET_DESC, IBL_CUBE_MIPS,
    IBL_CUBE_SIZE, IBL_DFG_SET_DESC, IBL_GLOBAL_PROBE_SET_DESC, IBL_MAX_MIP,
    IBL_PREFILTER_SET_DESC, IBL_SH_CHECK_SET_DESC, IBL_SH_PROJECT_SET_DESC,
    IBL_SH_REDUCE_SET_DESC,
};
use super::pipelines::{IblPipelines, PREFILTER_PUSH_SIZE, PREFILTER_SAMPLES};

/// 一帧 IBL 的录制输入束（draw_frame 组装，record_frame 消费）。
///
/// `bake` 为 `None` = 本帧不重烘（② 段整段跳过、零屏障）；`set` 恒有——合成与透明
/// 前向的管线布局恒声明 group 4，即使 IBL 关也要绑一个合法集。
pub struct IblFrameDraw<'a> {
    /// 本帧烘焙计划 + 资源族（None = 不录）。
    pub bake: Option<IblBakeDraw<'a>>,
    /// 合成/透明前向的 IBL 描述符集（恒绑）。
    pub set: DescSet,
}

impl IblFrameDraw<'_> {
    /// ② 段：录烘焙链（捕获 → SH 投影/归约/自检 → GlobalProbe → 预滤波；DFG LUT 只首次）。
    pub fn record_bake(&self, device: &Device, cb: vk::CommandBuffer, slot: usize) {
        if let Some(bake) = &self.bake {
            bake.gpu.record_bake(device, cb, slot, bake.plan);
        }
    }
}

/// 一帧烘焙的录制束：自治运行时包 + 计划。
pub struct IblBakeDraw<'a> {
    pub gpu: &'a IblGpu,
    pub plan: IblBakePlan,
}

/// ② 段烘焙链核心录制函数（空计划直接返回，零屏障）。
///
/// 布局纪律（同图不同子资源）：初始化和 DFG LUT 各自一次性迁移；捕获链全程
/// `GENERAL`（写 mip0 / 读 mip0 / 写 mip1..8），链尾一条**全子资源**屏障转
/// `SHADER_READ_ONLY`。`ibl_enabled=false` 的非初始化帧只留一次 `UNDEFINED` 迁移。
pub(crate) fn record_ibl_bake(
    device: &Device,
    cb: vk::CommandBuffer,
    slot: usize,
    plan: IblBakePlan,
    pipelines: &IblPipelines,
    sets: &IblDescriptorSets,
    targets: &IblTargets,
) {
    if plan.is_empty() {
        return;
    }
    let color = vk::ImageAspectFlags::COLOR;
    // 读侧阶段：合成与透明前向都是片元采样；预滤波/SH 投影/GI 采样是 compute 采样
    let read_stage =
        vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER;
    let cube_image = targets.cube_image();
    let dfg_image = targets.dfg_image();

    unsafe {
        // ---- 首次：布局初始化 + 缓冲清零（一辈子一次）----
        if plan.init {
            ImageBarrier::transition(
                cube_image,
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
                dfg_image,
                color,
                (
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                ),
                (vk::PipelineStageFlags::TOP_OF_PIPE, read_stage),
                (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ),
            )
            .record(device, cb);
            // SH / stats / GlobalProbe 清零：首帧捕获之前被读到也是确定值
            device.cmd_fill_buffer(cb, targets.sh_buffer().raw(), 0, vk::WHOLE_SIZE, 0);
            device.cmd_fill_buffer(cb, targets.stats_buffer().raw(), 0, vk::WHOLE_SIZE, 0);
            device.cmd_fill_buffer(cb, targets.probe_buffer().raw(), 0, vk::WHOLE_SIZE, 0);
            MemoryBarrierDesc {
                src_stage: vk::PipelineStageFlags::TRANSFER,
                src_access: vk::AccessFlags::TRANSFER_WRITE,
                dst_stage: read_stage,
                dst_access: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
            }
            .record(device, cb);
        }

        // ---- DFG LUT（一次性）：READ_ONLY → GENERAL → dispatch → READ_ONLY ----
        if plan.dfg {
            ImageBarrier::transition(
                dfg_image,
                color,
                (
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                ),
                (read_stage, vk::PipelineStageFlags::COMPUTE_SHADER),
                (vk::AccessFlags::SHADER_READ, vk::AccessFlags::SHADER_WRITE),
            )
            .record(device, cb);
            // 二维派发：workgroup 8×8，两个轴都要铺满 128
            let dfg = pipelines.brdf_lut.handles();
            dfg.bind(device, cb, &[DescSet::new(&IBL_DFG_SET_DESC, sets.dfg_set)]);
            let groups = DFG_LUT_SIZE.div_ceil(8);
            device.cmd_dispatch(cb, groups, groups, 1);
            // 下方图像布局迁移屏障已完整覆盖 COMPUTE/SHADER_WRITE → read_stage/SHADER_READ
            ImageBarrier::transition(
                dfg_image,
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

        if !plan.capture {
            return;
        }

        // ---- 捕获链：全子资源进 GENERAL（src 是上一轮的采样读，WAR）----
        ImageBarrier::transition(
            cube_image,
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
        // 缓冲的跨帧 WAR：上一帧的合成/透明/GI 读要排在下面的写之前
        MemoryBarrierDesc {
            src_stage: read_stage,
            src_access: vk::AccessFlags::SHADER_READ,
            dst_stage: vk::PipelineStageFlags::COMPUTE_SHADER,
            dst_access: vk::AccessFlags::SHADER_WRITE,
        }
        .record(device, cb);

        // 1) 天空 → mip0：每面一个 z 片，(32, 32, 6) 一次派发
        let capture = pipelines.capture.handles();
        capture.bind(
            device,
            cb,
            &[DescSet::new(&IBL_CAPTURE_SET_DESC, sets.capture_sets[slot])],
        );
        let face_groups = IBL_CUBE_SIZE.div_ceil(8);
        device.cmd_dispatch(cb, face_groups, face_groups, CUBE_LAYERS);

        // 2) mip0 写 → mip0 读（同子资源 RAW；只有 mip0 参与）
        ImageBarrier::transition(
            cube_image,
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

        // 3) SH 投影 → 归约 → 自检 → GlobalProbe 16 桶
        pipelines.sh_project.handles().record(
            device,
            cb,
            &[DescSet::new(&IBL_SH_PROJECT_SET_DESC, sets.project_set)],
            &[],
            1,
            Handoff::ComputeRead,
        );
        pipelines.sh_reduce.handles().record(
            device,
            cb,
            &[DescSet::new(&IBL_SH_REDUCE_SET_DESC, sets.reduce_set)],
            &[],
            1,
            Handoff::ComputeRead,
        );
        pipelines.sh_check.handles().record(
            device,
            cb,
            &[DescSet::new(&IBL_SH_CHECK_SET_DESC, sets.check_set)],
            &[],
            1,
            Handoff::ComputeFragmentRead,
        );
        pipelines.global_probe.handles().record(
            device,
            cb,
            &[DescSet::new(&IBL_GLOBAL_PROBE_SET_DESC, sets.probe_set)],
            &[],
            1,
            Handoff::ComputeRead,
        );

        // 4) GGX 预滤波 mip1..8（每级一个 dispatch；源只读 mip0，级间不同子资源）
        let prefilter = pipelines.prefilter.handles();
        for (index, &samples) in PREFILTER_SAMPLES.iter().enumerate() {
            let mip = index as u32 + 1;
            let size = (IBL_CUBE_SIZE >> mip).max(1);
            let perceptual_roughness = mip as f32 / IBL_MAX_MIP;
            let mut push = [0u8; PREFILTER_PUSH_SIZE as usize];
            push[0..4].copy_from_slice(&perceptual_roughness.to_ne_bytes());
            push[4..8].copy_from_slice(&samples.to_ne_bytes());
            prefilter.bind(
                device,
                cb,
                &[DescSet::new(
                    &IBL_PREFILTER_SET_DESC,
                    sets.prefilter_sets[index],
                )],
            );
            device.cmd_push_constants(
                cb,
                prefilter.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &push,
            );
            device.cmd_dispatch(cb, size.div_ceil(8), size.div_ceil(8), CUBE_LAYERS);
        }

        // 缓冲写（SH/stats/probe）→ 采样读收口；图像全子资源转回 SHADER_READ_ONLY
        Handoff::ComputeFragmentRead.barrier().record(device, cb);
        ImageBarrier::transition(
            cube_image,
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
