//! 管线的布局配方：用哪个 shader 的哪些入口、按 set 编号排好的布局声明、push 范围。
//! 建 pipeline layout 前先拿配方和 shader ABI 表对账，对不上就拒绝创建并列出每一处问题；
//! 通过后从 [`SetLayouts`] 按声明取句柄组装。
//!
//! 对账口径：shader 入口用到的每个 `(set, binding)` 必须在第 set 个声明里有同种类的
//! binding，数量覆盖 shader 数组长度，可见阶段含该入口的阶段；runtime 长度数组
//!（bindless 表）还要求 PARTIALLY_BOUND——宿主按槽位逐个发布，从不写满。布局里
//! shader 没用到的 binding 不算错。入口用了 push 时，push 范围要覆盖它的字节数和阶段。

use std::ffi::CStr;

use ash::vk;

use crate::common::error::{Result, VulkanError};
use crate::render::core::device::context::Context;

use super::set_layout::{SetLayoutDesc, SetLayouts};
use super::shader_abi::ArrayShape;
use super::shader_library::{RuntimeShader, ShaderLibrary};

/// push 范围（偏移恒 0）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct PushRange {
    pub stages: vk::ShaderStageFlags,
    pub size: u32,
}

/// 一条管线的布局配方。`sets[i]` 就是 set i；`shader` 为外部着色器逻辑名（如 `"gbuffer_write"`）。
#[derive(Debug)]
pub(crate) struct PipelineDesc {
    pub label: &'static str,
    pub shader: &'static str,
    pub entries: &'static [&'static CStr],
    pub sets: &'static [&'static SetLayoutDesc],
    pub push: Option<PushRange>,
    /// dynamic rendering 附件格式声明（VUID-08914）：compute 管线为空切片 +
    /// None；图形管线至少一张颜色图，深度按实际附件有/无给 `Some`/`None`。
    pub color_formats: &'static [vk::Format],
    pub depth_format: Option<vk::Format>,
}

impl PipelineDesc {
    /// 单入口 `cs_main` 计算管线配方标准构造器（`push_size == 0` 表示无 push constants）。
    pub(crate) const fn compute(
        label: &'static str,
        shader: &'static str,
        sets: &'static [&'static SetLayoutDesc],
        push_size: u32,
    ) -> Self {
        Self::compute_entries(label, shader, &[c"cs_main"], sets, push_size)
    }

    /// 自定义入口名的计算管线配方构造器（同一着色器多入口如 `cs_measure` / `cs_adapt`）。
    pub(crate) const fn compute_entries(
        label: &'static str,
        shader: &'static str,
        entries: &'static [&'static CStr],
        sets: &'static [&'static SetLayoutDesc],
        push_size: u32,
    ) -> Self {
        Self {
            label,
            shader,
            entries,
            sets,
            push: if push_size > 0 {
                Some(PushRange {
                    stages: vk::ShaderStageFlags::COMPUTE,
                    size: push_size,
                })
            } else {
                None
            },
            color_formats: &[],
            depth_format: None,
        }
    }

    /// 无深度、无 push 的全屏三角形图形管线配方标准构造器（`vs_main` + `fs_main`）。
    pub(crate) const fn fullscreen(
        label: &'static str,
        shader: &'static str,
        sets: &'static [&'static SetLayoutDesc],
        color_formats: &'static [vk::Format],
    ) -> Self {
        Self::fullscreen_push(label, shader, sets, None, color_formats)
    }

    /// 带可选 push 范围的无深度全屏三角形图形管线配方构造器。
    pub(crate) const fn fullscreen_push(
        label: &'static str,
        shader: &'static str,
        sets: &'static [&'static SetLayoutDesc],
        push: Option<PushRange>,
        color_formats: &'static [vk::Format],
    ) -> Self {
        Self {
            label,
            shader,
            entries: &[c"vs_main", c"fs_main"],
            sets,
            push,
            color_formats,
            depth_format: None,
        }
    }

    /// 配方与着色器库中对应模块的全部不符项，空 = 通过（口径见模块注释）。
    #[cfg(test)]
    pub(crate) fn problems(&self, shaders: &ShaderLibrary) -> Vec<String> {
        match shaders.get(self.shader) {
            Ok(shader) => self.problems_with(shader),
            Err(err) => vec![err.to_string()],
        }
    }

    /// 配方与指定运行期着色器模块的全部不符项，空 = 通过。
    pub(crate) fn problems_with(&self, shader: &RuntimeShader) -> Vec<String> {
        let mut out = Vec::new();
        for desc in self.sets {
            out.extend(
                desc.problems()
                    .into_iter()
                    .map(|p| format!("{}: {p}", desc.name)),
            );
        }
        // Vulkan 1.3 保证的最小 maxPushConstantsSize 与 4B 对齐底线（VUID-00296/00297）
        if let Some(push) = self.push {
            if push.size == 0 {
                out.push("push 范围大小不能为 0".to_owned());
            } else if !push.size.is_multiple_of(4) {
                out.push(format!("push 范围大小 {}B 未按 4 字节对齐", push.size));
            }
            if push.size > 128 {
                out.push(format!(
                    "push 范围大小 {}B 超过 Vulkan 最低保证 128B",
                    push.size
                ));
            }
            if push.stages.is_empty() {
                out.push("push 范围缺少可见阶段".to_owned());
            }
        }
        if self.entries.is_empty() {
            out.push("管线没有声明任何 shader 入口".to_owned());
        }
        // 附件格式形状：有顶点入口的（图形）至少声明颜色或深度之一（depth-only
        // 合法），纯 compute 的必须没有
        let has_vs = self.entries.iter().any(|e| {
            shader
                .entry(e.to_str().unwrap_or(""))
                .is_some_and(|entry| entry.stage.contains(vk::ShaderStageFlags::VERTEX))
        });
        if has_vs && self.color_formats.is_empty() && self.depth_format.is_none() {
            out.push("图形管线没声明任何附件格式（颜色/深度至少一项）".to_owned());
        }
        if !has_vs && (!self.color_formats.is_empty() || self.depth_format.is_some()) {
            out.push("compute 管线不该声明附件格式".to_owned());
        }
        let mut seen_stages = vk::ShaderStageFlags::empty();
        for name in self.entries {
            let name = name.to_str().unwrap_or("<非 UTF-8>");
            if name.is_empty() {
                out.push("管线包含空的 shader 入口名".to_owned());
                continue;
            }
            let Some(entry) = shader.entry(name) else {
                out.push(format!("{} 里没有入口 {name}", shader.name()));
                continue;
            };
            if seen_stages.intersects(entry.stage) {
                out.push(format!("管线重复声明阶段 {:?}", entry.stage));
            }
            seen_stages |= entry.stage;
            if entry.stage.contains(vk::ShaderStageFlags::FRAGMENT)
                && entry.color_outputs as usize != self.color_formats.len()
            {
                out.push(format!(
                    "{name} 片段着色器输出 {} 个 @location，但管线声明了 {} 个 color_formats",
                    entry.color_outputs,
                    self.color_formats.len()
                ));
            }
            for r in &entry.resources {
                let at = format!("{name} @group({}) @binding({})", r.set, r.binding);
                let Some(set) = self.sets.get(r.set as usize) else {
                    out.push(format!("{at}：管线只声明了 {} 个 set", self.sets.len()));
                    continue;
                };
                let Some(b) = set.binding(r.binding) else {
                    out.push(format!("{at}：{} 里没有这个 binding", set.name));
                    continue;
                };
                if b.kind != r.kind {
                    out.push(format!(
                        "{at}：shader 是 {:?}，{} 声明的是 {:?}",
                        r.kind, set.name, b.kind
                    ));
                }
                match r.array {
                    ArrayShape::Single if b.count != 1 => {
                        out.push(format!(
                            "{at}：shader 不是数组，{} 声明了 {} 个",
                            set.name, b.count
                        ));
                    }
                    ArrayShape::Runtime
                        if !b
                            .flags
                            .contains(vk::DescriptorBindingFlags::PARTIALLY_BOUND) =>
                    {
                        out.push(format!(
                            "{at}：shader 是 runtime 数组，{} 缺 PARTIALLY_BOUND",
                            set.name
                        ));
                    }
                    _ => {}
                }
                if !b.stages.contains(entry.stage) {
                    out.push(format!(
                        "{at}：{} 的可见阶段 {:?} 不含 {:?}",
                        set.name, b.stages, entry.stage
                    ));
                }
            }
            if entry.immediate_size > 0 {
                match self.push {
                    None => out.push(format!(
                        "{name} 用了 {}B push，管线没声明 push 范围",
                        entry.immediate_size
                    )),
                    Some(push) => {
                        if push.size < entry.immediate_size {
                            out.push(format!(
                                "{name} 用了 {}B push，push 范围只有 {}B",
                                entry.immediate_size, push.size
                            ));
                        }
                        if !push.stages.contains(entry.stage) {
                            out.push(format!(
                                "{name} 用了 push，push 范围阶段 {:?} 不含 {:?}",
                                push.stages, entry.stage
                            ));
                        }
                    }
                }
            }
        }
        out
    }

    /// 对账着色器库内对应模块，不过即报错。
    ///
    /// # Errors
    /// 缺失着色器或任一接口不符项。
    #[cfg(test)]
    pub(crate) fn check(&self, shaders: &ShaderLibrary) -> Result<()> {
        let shader = shaders.get(self.shader)?;
        self.check_with(shader)
    }

    /// 对账指定运行期着色器模块，不过即报错。
    ///
    /// # Errors
    /// 任一不符项。
    pub(crate) fn check_with(&self, shader: &RuntimeShader) -> Result<()> {
        let problems = self.problems_with(shader);
        if problems.is_empty() {
            return Ok(());
        }
        Err(VulkanError::Init(format!(
            "管线 {} 的布局配方与 shader {} 对不上：\n  - {}",
            self.label,
            shader.name(),
            problems.join("\n  - ")
        )))
    }

    /// 对账后组装 pipeline layout。
    ///
    /// # Errors
    /// 对账不过、有声明没登记，或创建失败。
    fn create_layout(
        &self,
        ctx: &Context,
        layouts: &SetLayouts,
        shader: &RuntimeShader,
    ) -> Result<vk::PipelineLayout> {
        self.check_with(shader)?;
        let device = &ctx.device;
        let set_layouts = self
            .sets
            .iter()
            .map(|d| layouts.get(d))
            .collect::<Result<Vec<_>>>()?;
        let push_ranges: Vec<vk::PushConstantRange> = self
            .push
            .iter()
            .map(|p| {
                vk::PushConstantRange::default()
                    .stage_flags(p.stages)
                    .offset(0)
                    .size(p.size)
            })
            .collect();
        let info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&push_ranges);
        let layout = unsafe { device.create_pipeline_layout(&info, None) }?;
        ctx.name_object(layout, &format!("pipeline_layout: {}", self.label));
        Ok(layout)
    }

    /// 建管线的公共骨架（首次构建与运行期热重载统一从 [`ShaderLibrary`] 按名查模块）：
    /// 查模块 → 对账并组装 layout → shader module → 各入口的阶段信息 → 交给 `assemble` 建管线本体。
    /// module 在 `assemble` 返回后销毁；`assemble` 成功即接管 layout，失败则 layout 在这里销毁。
    ///
    /// # Errors
    /// 缺着色器、对账不过、layout / module 创建失败，或 `assemble` 的错误。
    pub(crate) fn build<T>(
        &self,
        ctx: &Context,
        layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        assemble: impl FnOnce(
            vk::PipelineLayout,
            &[vk::PipelineShaderStageCreateInfo<'static>],
        ) -> Result<T>,
    ) -> Result<T> {
        let shader = shaders.get(self.shader)?;
        let layout = self.create_layout(ctx, layouts, shader)?;
        let device = &ctx.device;
        let result = shader.create_module(device).and_then(|module| {
            let stages: Vec<_> = self
                .entries
                .iter()
                .filter_map(|name| {
                    let entry = shader.entry(name.to_str().ok()?)?;
                    Some(
                        vk::PipelineShaderStageCreateInfo::default()
                            .stage(entry.stage)
                            .module(module)
                            .name(name),
                    )
                })
                .collect();
            let result = assemble(layout, &stages);
            unsafe { device.destroy_shader_module(module, None) };
            result
        });
        if result.is_err() {
            unsafe { device.destroy_pipeline_layout(layout, None) };
        }
        result
    }
}
