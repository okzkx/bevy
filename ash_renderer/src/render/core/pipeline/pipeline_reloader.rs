//! 着色器热重载管线原位重建助手（公共标准件）。
//!
//! 把各渲染功能包里重复出现的「查脏着色器集 → 按运行期覆盖层重建管线 → 原位替换并安全释放旧句柄 →
//! 登记重建标签」收拢成单一轻型上下文，调用现场一行一条管线。

use std::collections::HashSet;

use crate::common::error::Result;
use crate::render::core::binding::pipeline_layout::PipelineDesc;
use crate::render::core::binding::set_layout::SetLayouts;
use crate::render::core::binding::shader_overrides::ShaderOverrides;
use crate::render::core::device::context::Context;

use super::compute::ComputePipeline;
use super::fullscreen::FullscreenPipeline;

/// 单次热重载周期内复用的管线重建上下文（前提：调用方已完成 `device_wait_idle`）。
pub struct PipelineReloader<'a> {
    ctx: &'a Context,
    layouts: &'a SetLayouts,
    overrides: &'a ShaderOverrides,
    dirty: &'a HashSet<String>,
    rebuilt: &'a mut Vec<&'static str>,
}

impl<'a> PipelineReloader<'a> {
    /// 构造热重载上下文；`rebuilt` 收集本次实际重建的管线标签。
    pub fn new(
        ctx: &'a Context,
        layouts: &'a SetLayouts,
        overrides: &'a ShaderOverrides,
        dirty: &'a HashSet<String>,
        rebuilt: &'a mut Vec<&'static str>,
    ) -> Self {
        Self {
            ctx,
            layouts,
            overrides,
            dirty,
            rebuilt,
        }
    }

    /// 借用同一脏集与输出清单，但切换为局部私有 `SetLayouts`（供 IBL / Hi-Z 归约等内部布局管线复用）。
    pub(crate) fn with_layouts<'b>(&'b mut self, layouts: &'b SetLayouts) -> PipelineReloader<'b> {
        PipelineReloader {
            ctx: self.ctx,
            layouts,
            overrides: self.overrides,
            dirty: self.dirty,
            rebuilt: self.rebuilt,
        }
    }

    #[must_use]
    pub(crate) fn ctx(&self) -> &'a Context {
        self.ctx
    }

    #[must_use]
    pub(crate) fn layouts(&self) -> &'a SetLayouts {
        self.layouts
    }

    #[must_use]
    pub(crate) fn overrides(&self) -> &'a ShaderOverrides {
        self.overrides
    }

    /// 配方对应的着色器是否在本次脏集中。
    #[must_use]
    pub(crate) fn is_dirty(&self, desc: &PipelineDesc) -> bool {
        self.dirty.contains(desc.shader.name)
    }

    /// 指定入口着色器名是否在本次脏集中。
    #[must_use]
    pub(crate) fn is_shader_dirty(&self, shader_name: &str) -> bool {
        self.dirty.contains(shader_name)
    }

    /// 原始脏着色器集合（供尚未切换的嵌套管线组过渡转发）。
    #[must_use]
    pub(crate) fn dirty(&self) -> &'a HashSet<String> {
        self.dirty
    }

    /// 已重建标签列表的当前长度（供模块在调用前后判断本包是否有管线重建）。
    #[must_use]
    pub(crate) fn rebuilt_len(&self) -> usize {
        self.rebuilt.len()
    }

    /// 已重建标签列表可变引用（供嵌套管线组写入重建标签）。
    pub(crate) fn rebuilt_mut(&mut self) -> &mut Vec<&'static str> {
        self.rebuilt
    }

    /// 记录一条已通过自定义流程重建完成的管线标签。
    pub(crate) fn record_rebuilt(&mut self, desc: &PipelineDesc) {
        self.rebuilt.push(desc.label);
    }

    /// 命中脏集时原位重建单入口 compute 管线（旧管线经 `Drop` 销毁），返回是否触发重建。
    pub(crate) fn compute(
        &mut self,
        slot: &mut ComputePipeline,
        desc: &PipelineDesc,
    ) -> Result<bool> {
        if !self.is_dirty(desc) {
            return Ok(false);
        }
        *slot = ComputePipeline::new_with(self.ctx, desc, self.layouts, self.overrides)?;
        self.rebuilt.push(desc.label);
        Ok(true)
    }

    /// 可选 compute 管线（如硬件光追相关通道）命中脏集时原位重建；`None` 时直接跳过。
    pub(crate) fn opt_compute(
        &mut self,
        slot: &mut Option<ComputePipeline>,
        desc: &PipelineDesc,
    ) -> Result<bool> {
        if let Some(pipe) = slot {
            self.compute(pipe, desc)
        } else {
            Ok(false)
        }
    }

    /// 命中脏集时原位重建全屏三角形图形管线，返回是否触发重建。
    pub(crate) fn fullscreen(
        &mut self,
        slot: &mut FullscreenPipeline,
        desc: &PipelineDesc,
    ) -> Result<bool> {
        if !self.is_dirty(desc) {
            return Ok(false);
        }
        *slot = FullscreenPipeline::new_with(self.ctx, desc, self.layouts, self.overrides)?;
        self.rebuilt.push(desc.label);
        Ok(true)
    }

    /// 可选全屏管线命中脏集时原位重建；`None` 时直接跳过。
    pub(crate) fn opt_fullscreen(
        &mut self,
        slot: &mut Option<FullscreenPipeline>,
        desc: &PipelineDesc,
    ) -> Result<bool> {
        if let Some(pipe) = slot {
            self.fullscreen(pipe, desc)
        } else {
            Ok(false)
        }
    }

    /// 自定义图形/特化管线命中脏集时调用 `build` 原位替换并登记标签，返回是否触发重建。
    pub(crate) fn custom<T>(
        &mut self,
        slot: &mut T,
        desc: &PipelineDesc,
        build: impl FnOnce(&Context, &SetLayouts, &ShaderOverrides) -> Result<T>,
    ) -> Result<bool> {
        if !self.is_dirty(desc) {
            return Ok(false);
        }
        *slot = build(self.ctx, self.layouts, self.overrides)?;
        self.rebuilt.push(desc.label);
        Ok(true)
    }
}

/// 纯 CPU 替换辅助（同源实现，供无设备单测验证原位替换与旧对象 Drop 语义）。
#[cfg(test)]
fn reload_slot_if_dirty<T>(
    slot: &mut T,
    desc: &PipelineDesc,
    dirty: &HashSet<String>,
    rebuilt: &mut Vec<&'static str>,
    build: impl FnOnce() -> Result<T>,
) -> Result<bool> {
    if !dirty.contains(desc.shader.name) {
        return Ok(false);
    }
    *slot = build()?;
    rebuilt.push(desc.label);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;
    use crate::render::core::binding::shader_abi;

    struct DropCounter(Arc<AtomicUsize>, u32);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn reload_slot_replaces_and_drops_old_only_when_shader_dirty() {
        let desc = PipelineDesc::compute("test_pipe", &shader_abi::CULL, &[], 0);
        let drops = Arc::new(AtomicUsize::new(0));
        let mut slot = DropCounter(Arc::clone(&drops), 1);
        let mut rebuilt = Vec::new();

        // 未命中脏集：不重建、不 Drop 旧句柄、不写标签
        let clean_dirty = HashSet::from(["other_shader".to_owned()]);
        let hit = reload_slot_if_dirty(&mut slot, &desc, &clean_dirty, &mut rebuilt, || {
            Ok(DropCounter(Arc::clone(&drops), 2))
        })
        .unwrap();
        assert!(!hit);
        assert_eq!(slot.1, 1);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert!(rebuilt.is_empty());

        // 命中脏集：原位替换、旧句柄被立即 Drop、登记标签
        let matching_dirty = HashSet::from([desc.shader.name.to_owned()]);
        let hit = reload_slot_if_dirty(&mut slot, &desc, &matching_dirty, &mut rebuilt, || {
            Ok(DropCounter(Arc::clone(&drops), 2))
        })
        .unwrap();
        assert!(hit);
        assert_eq!(slot.1, 2);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(rebuilt, vec!["test_pipe"]);
    }

    #[test]
    fn const_pipeline_desc_builders_produce_expected_shapes() {
        use ash::vk;

        let comp = PipelineDesc::compute("c", &shader_abi::CULL, &[], 16);
        assert_eq!(comp.entries, &[c"cs_main"]);
        assert_eq!(
            comp.push.map(|p| (p.stages, p.size)),
            Some((vk::ShaderStageFlags::COMPUTE, 16))
        );
        assert!(comp.color_formats.is_empty());
        assert!(comp.depth_format.is_none());

        let comp_no_push = PipelineDesc::compute("c0", &shader_abi::CULL, &[], 0);
        assert!(comp_no_push.push.is_none());

        let fs = PipelineDesc::fullscreen(
            "fs",
            &shader_abi::BLOOM_DOWN,
            &[],
            &[vk::Format::R16G16B16A16_SFLOAT],
        );
        assert_eq!(fs.entries, &[c"vs_main", c"fs_main"]);
        assert!(fs.push.is_none());
        assert_eq!(fs.color_formats, &[vk::Format::R16G16B16A16_SFLOAT]);
        assert!(fs.depth_format.is_none());
    }
}
