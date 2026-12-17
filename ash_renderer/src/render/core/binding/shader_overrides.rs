//! 运行期着色器覆盖层：以构建期内嵌的 [`Shader`] 静态表作默认兜底，
//! 运行期热重编通过的着色器叠在 [`ShaderOverrides`] 上，供管线重建按 `stem` 解析。

use std::collections::HashMap;

use ash::{vk, Device};
use ash_shader_compiler::{
    CompiledShader, ReflectedEntry, ReflectedResource, ShaderArrayShape, ShaderDescKind,
    ShaderStageKind,
};

use crate::common::error::{Result, VulkanError};

use super::set_layout::DescKind;
use super::shader_abi::{ArrayShape, EntryAbi, ResourceUse, Shader};

/// 运行期反射出的单个着色器入口点（与静态 [`EntryAbi`] 同构）。
#[derive(Clone, Debug)]
pub(crate) struct RuntimeEntryAbi {
    pub(crate) name: String,
    pub(crate) stage: vk::ShaderStageFlags,
    pub(crate) immediate_size: u32,
    pub(crate) color_outputs: u32,
    pub(crate) resources: Vec<ResourceUse>,
}

/// 运行期热重编得到的单个着色器模块（SPIR-V 词流 + 逐入口 ABI 反射表）。
#[derive(Clone, Debug)]
pub struct RuntimeShader {
    pub(crate) name: String,
    pub(crate) spv_words: Vec<u32>,
    pub(crate) entries: Vec<RuntimeEntryAbi>,
}

impl RuntimeShader {
    /// 从共享编译器 [`CompiledShader`] 转换成渲染器内部运行期着色器结构。
    #[must_use]
    pub fn from_compiled(compiled: CompiledShader) -> Self {
        let entries = compiled
            .abi
            .entries
            .into_iter()
            .map(convert_entry)
            .collect();
        Self {
            name: compiled.abi.name,
            spv_words: compiled.spv_words,
            entries,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 创建 Vulkan `VkShaderModule`（调用方负责销毁）。
    ///
    /// # Errors
    /// `vkCreateShaderModule` 失败。
    pub(crate) fn create_module(&self, device: &Device) -> Result<vk::ShaderModule> {
        unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(&self.spv_words),
                None,
            )
        }
        .map_err(VulkanError::from)
    }
}

/// 统一借用视图：屏蔽静态内嵌 [`EntryAbi`] 与运行期 [`RuntimeEntryAbi`] 的存储差异。
#[derive(Clone, Copy, Debug)]
pub(crate) struct EntryAbiView<'a> {
    pub(crate) stage: vk::ShaderStageFlags,
    pub(crate) immediate_size: u32,
    pub(crate) color_outputs: u32,
    pub(crate) resources: &'a [ResourceUse],
}

impl<'a> From<&'a EntryAbi> for EntryAbiView<'a> {
    fn from(entry: &'a EntryAbi) -> Self {
        Self {
            stage: entry.stage,
            immediate_size: entry.immediate_size,
            color_outputs: entry.color_outputs,
            resources: entry.resources,
        }
    }
}

impl<'a> From<&'a RuntimeEntryAbi> for EntryAbiView<'a> {
    fn from(entry: &'a RuntimeEntryAbi) -> Self {
        Self {
            stage: entry.stage,
            immediate_size: entry.immediate_size,
            color_outputs: entry.color_outputs,
            resources: &entry.resources,
        }
    }
}

/// 建管线或 ABI 对账时的着色器来源：默认用编译期内嵌版本，命中热重载时用覆盖层。
#[derive(Clone, Copy, Debug)]
pub(crate) enum ShaderSource<'a> {
    Builtin(&'static Shader),
    Override(&'a RuntimeShader),
}

impl<'a> ShaderSource<'a> {
    #[must_use]
    pub(crate) fn name(self) -> &'a str {
        match self {
            Self::Builtin(s) => s.name,
            Self::Override(s) => &s.name,
        }
    }

    #[must_use]
    pub(crate) fn entry(self, name: &str) -> Option<EntryAbiView<'a>> {
        match self {
            Self::Builtin(s) => s.entry(name).map(EntryAbiView::from),
            Self::Override(s) => s
                .entries
                .iter()
                .find(|e| e.name == name)
                .map(EntryAbiView::from),
        }
    }

    /// 创建 Vulkan `VkShaderModule`（调用方负责销毁）。
    pub(crate) fn create_module(self, device: &Device) -> Result<vk::ShaderModule> {
        match self {
            Self::Builtin(s) => s.create_module(device),
            Self::Override(s) => s.create_module(device),
        }
    }
}

/// 运行期着色器覆盖表：按入口 `stem` 存放已校验通过的热重载模块，未命中自动回退内嵌静态表。
#[derive(Clone, Debug, Default)]
pub struct ShaderOverrides {
    entries: HashMap<String, RuntimeShader>,
}

impl ShaderOverrides {
    /// 仅解析指定静态着色器对应的来源：命中覆盖表取新模块，否则回退内置。
    #[must_use]
    pub(crate) fn resolve(&self, builtin: &'static Shader) -> ShaderSource<'_> {
        match self.entries.get(builtin.name) {
            Some(runtime) => ShaderSource::Override(runtime),
            None => ShaderSource::Builtin(builtin),
        }
    }

    /// 安装或替换一个热重编着色器模块。
    pub fn insert(&mut self, shader: RuntimeShader) {
        self.entries.insert(shader.name.clone(), shader);
    }

    /// 批量合并一组运行期覆盖着色器。
    pub fn extend_from(&mut self, shaders: impl IntoIterator<Item = RuntimeShader>) {
        for shader in shaders {
            self.insert(shader);
        }
    }

    /// 当前已覆盖的着色器 stem 清单（排序后返回，方便界面与 BRP 稳定展示）。
    #[must_use]
    pub fn overridden_stems(&self) -> Vec<String> {
        let mut stems: Vec<String> = self.entries.keys().cloned().collect();
        stems.sort();
        stems
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn convert_entry(entry: ReflectedEntry) -> RuntimeEntryAbi {
    RuntimeEntryAbi {
        name: entry.name,
        stage: match entry.stage {
            ShaderStageKind::Vertex => vk::ShaderStageFlags::VERTEX,
            ShaderStageKind::Fragment => vk::ShaderStageFlags::FRAGMENT,
            ShaderStageKind::Compute => vk::ShaderStageFlags::COMPUTE,
        },
        immediate_size: entry.immediate_size,
        color_outputs: entry.color_outputs,
        resources: entry.resources.into_iter().map(convert_resource).collect(),
    }
}

fn convert_resource(res: ReflectedResource) -> ResourceUse {
    ResourceUse {
        set: res.set,
        binding: res.binding,
        kind: match res.kind {
            ShaderDescKind::UniformBuffer => DescKind::UniformBuffer,
            ShaderDescKind::StorageBuffer => DescKind::StorageBuffer,
            ShaderDescKind::SampledImage => DescKind::SampledImage,
            ShaderDescKind::StorageImage => DescKind::StorageImage,
            ShaderDescKind::Sampler => DescKind::Sampler,
            ShaderDescKind::AccelerationStructure => DescKind::AccelerationStructure,
        },
        array: match res.array {
            ShaderArrayShape::Single => ArrayShape::Single,
            ShaderArrayShape::Runtime => ArrayShape::Runtime,
        },
    }
}
