//! 透明层的三条 compute 管线（`collect`/`sort`/`gather`）与零拷贝录制计划。
//!
//! - `collect → sort` 使用 [`Handoff::ComputeReadWrite`] 保证 RAW + WAW 同步闭环；
//! - `TransparentSortPlan<'a>` 借用预生成的 105 组 `(k, j)` 只读切片，零每帧堆克隆。

use std::collections::HashSet;

use ash::{vk, Device};
use bevy::log::info;

use ash_common::bytes::put_u32;
use ash_render_core::error::{Result, VulkanError};
use ash_render_core::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use ash_render_core::core::binding::set_layout::{DescSet, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::core::pipeline::compute::ComputePipeline;
use ash_render_core::core::record::compute::{ComputeHandles, Handoff};
use ash_render_core::core::binding::shared_layouts::LIGHT_CLUSTER_SET_DESC;
use ash_render_core::resident::tables::instance_table::INSTANCE_SET_DESC;

use super::super::config::{
    bitonic_sequence, TRANSPARENT_CAPACITY, TRANSPARENT_PUSH_SIZE, TRANSPARENT_SORT_PUSH,
};
use super::super::resources::TRANSPARENT_SET_DESC;

const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;

pub(crate) static TRANSPARENT_COLLECT_PIPELINE: PipelineDesc = PipelineDesc {
    label: "transparent_collect",
    shader: "transparent_collect",
    entries: &[c"cs_main"],
    sets: &[
        &INSTANCE_SET_DESC,
        &LIGHT_CLUSTER_SET_DESC,
        &TRANSPARENT_SET_DESC,
    ],
    push: Some(PushRange {
        stages: CS,
        size: TRANSPARENT_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

pub(crate) static TRANSPARENT_SORT_PIPELINE: PipelineDesc = PipelineDesc {
    label: "transparent_sort",
    shader: "transparent_sort",
    entries: &[c"cs_main"],
    sets: &[&TRANSPARENT_SET_DESC],
    push: Some(PushRange {
        stages: CS,
        size: TRANSPARENT_SORT_PUSH,
    }),
    color_formats: &[],
    depth_format: None,
};

pub(crate) static TRANSPARENT_GATHER_PIPELINE: PipelineDesc = PipelineDesc {
    label: "transparent_gather",
    shader: "transparent_gather",
    entries: &[c"cs_main"],
    sets: &[&INSTANCE_SET_DESC, &TRANSPARENT_SET_DESC],
    push: Some(PushRange {
        stages: CS,
        size: TRANSPARENT_PUSH_SIZE,
    }),
    color_formats: &[],
    depth_format: None,
};

/// `collect` 的一次 dispatch；push = 在场行数。
#[derive(Clone, Copy)]
pub struct TransparentCollectDraw {
    pub pass: ComputeHandles,
    pub push: [u8; TRANSPARENT_PUSH_SIZE as usize],
    pub groups: u32,
}

/// `gather` 的一次 dispatch；push = 在场行数，shader 用它挡越界线程。
#[derive(Clone, Copy)]
pub struct TransparentGatherDraw {
    pub pass: ComputeHandles,
    pub push: [u8; TRANSPARENT_PUSH_SIZE as usize],
    pub groups: u32,
}

/// 一帧的 bitonic 排序计划：零拷贝借用预生成的 105 组 `(k, j)` 常量切片。
#[derive(Clone, Copy)]
pub struct TransparentSortPlan<'a> {
    pub pass: ComputeHandles,
    /// 每次 dispatch 的线程组数：每线程处理一对元素。
    pub groups: u32,
    pub passes: &'a [[u8; TRANSPARENT_SORT_PUSH as usize]],
}

/// 透明层的三条 compute 管线。
pub struct TransparentPasses {
    sort: ComputePipeline,
    /// 容量固定，序列建管线时生成一次；每帧零拷贝借出。
    sort_passes: Vec<[u8; TRANSPARENT_SORT_PUSH as usize]>,
    collect: ComputePipeline,
    gather: ComputePipeline,
}

impl TransparentPasses {
    /// 中途失败时已建的管线随作用域释放；set 布局归各自资源销毁。
    ///
    /// # Errors
    /// 配方对账不过，或 shader module / layout / pipeline 任一创建失败。
    pub fn new(ctx: &Context, layouts: &SetLayouts, shaders: &ShaderLibrary) -> Result<Self> {
        let sort_passes = bitonic_sequence(TRANSPARENT_CAPACITY)?;
        let sort = ComputePipeline::new(ctx, &TRANSPARENT_SORT_PIPELINE, layouts, shaders)?;
        let collect = ComputePipeline::new(ctx, &TRANSPARENT_COLLECT_PIPELINE, layouts, shaders)?;
        let gather = ComputePipeline::new(ctx, &TRANSPARENT_GATHER_PIPELINE, layouts, shaders)?;
        info!(
            "透明层 compute 三件就绪: collect（[instance_set, cluster, transparent]）/ sort（[transparent]）/ gather（[instance_set, transparent]）"
        );
        Ok(Self {
            sort,
            sort_passes,
            collect,
            gather,
        })
    }

    pub(crate) fn reload_if_affected(
        &mut self,
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        dirty: &HashSet<String>,
        rebuilt: &mut Vec<&'static str>,
    ) -> Result<()> {
        self.sort.reload_if_affected(
            ctx,
            &TRANSPARENT_SORT_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )?;
        self.collect.reload_if_affected(
            ctx,
            &TRANSPARENT_COLLECT_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )?;
        self.gather.reload_if_affected(
            ctx,
            &TRANSPARENT_GATHER_PIPELINE,
            layouts,
            shaders,
            dirty,
            rebuilt,
        )
    }

    /// # Errors
    /// 在场行数超过 [`TRANSPARENT_CAPACITY`]。
    pub fn collect(&self, count: u32) -> Result<TransparentCollectDraw> {
        if count > TRANSPARENT_CAPACITY {
            return Err(VulkanError::Capacity(format!(
                "在场行数 {count} 超出透明行容量 {TRANSPARENT_CAPACITY}——显式报错不截断"
            )));
        }
        Ok(TransparentCollectDraw {
            pass: self.collect.handles(),
            push: count_push(count),
            groups: count.div_ceil(64),
        })
    }

    #[must_use]
    pub fn gather(&self, count: u32) -> TransparentGatherDraw {
        TransparentGatherDraw {
            pass: self.gather.handles(),
            push: count_push(count),
            groups: count.div_ceil(64),
        }
    }

    #[must_use]
    pub fn sort_plan(&self) -> TransparentSortPlan<'_> {
        TransparentSortPlan {
            pass: self.sort.handles(),
            groups: (TRANSPARENT_CAPACITY / 2).div_ceil(64),
            passes: &self.sort_passes,
        }
    }
}

fn count_push(count: u32) -> [u8; TRANSPARENT_PUSH_SIZE as usize] {
    let mut push = [0u8; TRANSPARENT_PUSH_SIZE as usize];
    put_u32(&mut push, 0, count);
    push
}

impl TransparentCollectDraw {
    /// 录制 `collect`；使用 [`Handoff::ComputeReadWrite`] 补齐 RAW + WAW 屏障，确保后续
    /// `sort` 对同一索引/键缓冲的原地读改写严格排在 `collect` 写之后。
    pub(crate) fn record(
        &self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        instance_set: DescSet,
        cluster_set: DescSet,
        transparent_set: DescSet,
    ) {
        unsafe {
            self.pass.record(
                device,
                command_buffer,
                &[instance_set, cluster_set, transparent_set],
                &self.push,
                self.groups,
                Handoff::ComputeReadWrite,
            );
        }
    }
}

impl TransparentSortPlan<'_> {
    /// 录制排序：只绑一次，逐个 `(k, j)` dispatch，每步之间插 `ComputeReadWrite` 屏障。
    pub(crate) fn record(
        &self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        transparent_set: DescSet,
    ) {
        unsafe {
            self.pass.bind(device, command_buffer, &[transparent_set]);
            for pass in self.passes {
                self.pass.dispatch(
                    device,
                    command_buffer,
                    pass,
                    self.groups,
                    Handoff::ComputeReadWrite,
                );
            }
        }
    }
}

impl TransparentGatherDraw {
    /// 录制 `gather`；自带屏障让后续间接绘制读到新命令。
    pub(crate) fn record(
        &self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        instance_set: DescSet,
        transparent_set: DescSet,
    ) {
        unsafe {
            self.pass.record(
                device,
                command_buffer,
                &[instance_set, transparent_set],
                &self.push,
                self.groups,
                Handoff::IndirectCommandRead,
            );
        }
    }
}
