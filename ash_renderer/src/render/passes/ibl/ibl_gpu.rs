//! IBL 自治运行时包：两阶段初始化（[`IblStage`] → [`IblGpu`]）与提交后状态发布。
//!
//! 生命周期：进程级（不随 swapchain 重建）。
//! 析构契约：[`IblGpu`] 字段严格按 `pipelines → sets → _layouts → targets → state` 声明，
//! 依靠 Rust 确定性字段 Drop 顺序在编译期保证先毁管线、再毁池与集、再毁布局、最后毁图与缓冲，
//! 零 `Option<ComputePipeline>`、零生产 `panic!`、零手写 `Drop`。

use std::collections::HashSet;

use ash::{vk, Device};
use bevy::log::info;
use bevy::prelude::Resource;

use crate::common::error::Result;
use crate::render::core::binding::set_layout::{DescSet, SetLayout};
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::buffer::BufferHandle;
use crate::render::core::device::context::Context;
use crate::render::core::pipeline::pipeline_reloader::PipelineReloader;
use crate::render::resident::tables::frame_uniform_table::FrameUniformTable;

use super::config::bake_plan::{BakeState, MIN_CAPTURE_INTERVAL_SECS};
use super::config::{IblBakeInput, IblBakePlan};
use super::passes::bake_draw::{record_ibl_bake, IblBakeDraw, IblFrameDraw};
use super::passes::IblPipelines;
use super::resources::readback::{readback_cube, readback_dfg};
use super::resources::{
    IblDescriptorSets, IblLayouts, IblTargets, CUBE_LAYERS, DFG_LUT_SIZE, IBL_CUBE_MIPS,
    IBL_CUBE_SIZE, IBL_PROBE_BUCKETS, IBL_PROBE_BUFFER_SIZE, IBL_SH_BUFFER_SIZE,
};

/// 阶段 A 产物：已建进程级目标、描述符集布局与全部集，交出 `IBL_SET_DESC` 布局登记 `SetLayouts`。
pub struct IblStage {
    sets: IblDescriptorSets,
    layouts: IblLayouts,
    targets: IblTargets,
    max_sets: u32,
}

impl IblStage {
    /// 阶段 A：建环境 cubemap、DFG LUT、SH/stats/probe 缓冲、全部 set 布局与描述符集。
    ///
    /// # Errors
    /// 格式能力不足、设备 `maxBoundDescriptorSets < 5` 或任一 Vulkan 创建失败（成败路径零泄漏）。
    pub fn new(ctx: &Context, frame_uniform_table: &FrameUniformTable) -> Result<Self> {
        let (targets, max_sets) = IblTargets::new(ctx)?;
        let layouts = IblLayouts::new(&ctx.device)?;
        let sets = IblDescriptorSets::new(&ctx.device, &layouts, &targets, frame_uniform_table)?;
        Ok(Self {
            sets,
            layouts,
            targets,
            max_sets,
        })
    }

    /// 帧集声明的布局（登记给合成/透明前向/反射/GI 管线配方）。
    #[must_use]
    pub fn set_layout(&self) -> SetLayout {
        self.layouts.frame_set_layout()
    }

    /// 阶段 B：装配七条内部 compute 管线，产出自治运行时包 [`IblGpu`]。
    ///
    /// # Errors
    /// 任一 compute 管线编译/创建失败。
    pub fn finish(self, ctx: &Context) -> Result<IblGpu> {
        let internal = self.layouts.internal_set_layouts()?;
        let pipelines = IblPipelines::new(ctx, &internal)?;
        info!(
            "环境光照资源就绪: cube {IBL_CUBE_SIZE}²×{CUBE_LAYERS} 面 ×{IBL_CUBE_MIPS} 级（mip0 锐利源，\
             1..8 预滤波）、DFG LUT {DFG_LUT_SIZE}²、SH {IBL_SH_BUFFER_SIZE}B、GlobalProbe \
             {IBL_PROBE_BUCKETS} 桶 {IBL_PROBE_BUFFER_SIZE}B；七条 compute 管线 \
             （capture/project/reduce/check/global_probe/prefilter/brdf_lut）；捕获节流 \
             {MIN_CAPTURE_INTERVAL_SECS}s；设备 maxBoundDescriptorSets = {}（合成/透明前向用到 5 组）",
            self.max_sets,
        );
        Ok(IblGpu {
            pipelines,
            sets: self.sets,
            _layouts: self.layouts,
            targets: self.targets,
            state: BakeState::default(),
        })
    }
}

/// 环境光照的自治 GPU 运行时包（进程级，由 [`IblStage::finish`] 构造）。
#[derive(Resource)]
pub struct IblGpu {
    // 严格声明序 = 析构序：管线 → 池/集 → set 布局 → 视图/图像/采样器/缓冲 → 纯 CPU 账本。
    pipelines: IblPipelines,
    sets: IblDescriptorSets,
    _layouts: IblLayouts,
    targets: IblTargets,
    state: BakeState,
}

impl IblGpu {
    /// 在调用方已排空 GPU（`device_wait_idle`）的前提下按脏着色器集合重建 IBL 内部管线，
    /// 并联动失效烘焙缓存使新着色器下一帧立即生效。
    pub fn reload_pipelines_idle(
        &mut self,
        ctx: &Context,
        overrides: &ShaderOverrides,
        dirty: &HashSet<String>,
    ) -> Result<Vec<&'static str>> {
        let mut rebuilt = Vec::new();
        let internal = self._layouts.internal_set_layouts()?;
        let mut r = PipelineReloader::new(ctx, &internal, overrides, dirty, &mut rebuilt);
        self.pipelines.reload_if_affected(&mut r)?;
        if !rebuilt.is_empty() {
            let rebuild_dfg = dirty.contains("brdf_lut");
            self.state.invalidate_for_reload(rebuild_dfg);
        }
        Ok(rebuilt)
    }

    /// 合成/透明前向/反射/GI 绑定的 IBL 集（group 4）。
    #[must_use]
    pub fn frame_set(&self) -> DescSet {
        self.sets.frame_set()
    }

    /// SH 系数缓冲的句柄（BRP 读数拷贝源）。
    #[must_use]
    pub fn sh_buffer(&self) -> BufferHandle {
        self.targets.sh_buffer()
    }

    /// 自检 stats 缓冲的句柄（BRP 读数拷贝源）。
    #[must_use]
    pub fn stats_buffer(&self) -> BufferHandle {
        self.targets.stats_buffer()
    }

    /// GlobalProbe 16 桶缓冲的句柄（BRP 读数拷贝源）。
    #[must_use]
    pub fn probe_buffer(&self) -> BufferHandle {
        self.targets.probe_buffer()
    }

    /// 首帧布局初始化是否已提交到 GPU（`ibl_census` 读回前的安全守卫）。
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.state.initialized
    }

    /// 捕获计数与最近一次已提交捕获的 hash（`ibl_stats` 回显）。
    #[must_use]
    pub fn bake_state(&self) -> (u64, u64) {
        (self.state.capture_count, self.state.last_hash)
    }

    /// `draw_frame` 每帧调用：纯判定本帧烘焙计划（不提前提交状态；落账在 [`Self::on_submitted`]）。
    #[must_use]
    pub fn prepare(&self, input: &IblBakeInput<'_>) -> IblBakePlan {
        self.state.plan(input)
    }

    /// 组装本帧录制束（空计划时 `bake = None`，`set` 恒绑）。
    #[must_use]
    pub fn frame_draw(&self, plan: IblBakePlan) -> IblFrameDraw<'_> {
        IblFrameDraw {
            bake: (!plan.is_empty()).then_some(IblBakeDraw { gpu: self, plan }),
            set: self.frame_set(),
        }
    }

    /// 仅在 `queue_submit` 成功后调用：发布布局初始化、DFG 完成与捕获 hash/节流账本。
    pub fn on_submitted(&mut self, plan: IblBakePlan) {
        self.state.commit(plan);
    }

    /// ② 段：录本帧烘焙计划（空计划直接返回）。
    pub fn record_bake(
        &self,
        device: &Device,
        cb: vk::CommandBuffer,
        slot: usize,
        plan: IblBakePlan,
    ) {
        record_ibl_bake(
            device,
            cb,
            slot,
            plan,
            &self.pipelines,
            &self.sets,
            &self.targets,
        );
    }

    /// 读回环境 cubemap 的某一级（6 面单次批量拷贝，原始 RGBA16F → f32）。
    ///
    /// # Errors
    /// 一次性 staging / 命令池 / 提交 / 映射失败。
    pub fn readback_cube(&self, ctx: &Context, mip: u32) -> Result<Vec<Vec<f32>>> {
        readback_cube(ctx, self.targets.cube_image(), mip)
    }

    /// 读回 DFG LUT（RGBA16F → f32，行主序）。
    ///
    /// # Errors
    /// 一次性 staging / 命令池 / 提交 / 映射失败。
    pub fn readback_dfg(&self, ctx: &Context) -> Result<Vec<f32>> {
        readback_dfg(ctx, self.targets.dfg_image())
    }
}
