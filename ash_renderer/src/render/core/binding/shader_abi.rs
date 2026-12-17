//! shader ABI 表：build.rs 用 naga 逐入口点反射出的资源使用（`OUT_DIR/shader_abi.rs`），
//! 每个 shader 一个 [`Shader`] 静态项，名字是文件名大写（`gbuffer_write.wgsl` →
//! `GBUFFER_WRITE`），spv 字节也挂在上面，管线取 shader 只认这一处。
//!
//! 表里只有入口真正用到的全局量：声明了却没被入口读写的 binding 不出现。

use ash::{vk, Device};

use super::set_layout::DescKind;
use crate::common::error::{Result, VulkanError};

/// shader 侧的数组形状。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArrayShape {
    /// 非数组。
    Single,
    /// `binding_array<T>`（长度在运行期定）。定长 binding_array 没有接入，build.rs 遇到即报错。
    Runtime,
}

/// 入口用到的一个资源。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResourceUse {
    pub set: u32,
    pub binding: u32,
    pub kind: DescKind,
    pub array: ArrayShape,
}

/// 一个入口点：名字、阶段、push（`var<immediate>`）字节数（0 = 不用 push）、
/// 片段着色器 `@location` 输出数（非片段阶段恒 0）、用到的资源。
#[derive(Debug)]
pub(crate) struct EntryAbi {
    pub name: &'static str,
    pub stage: vk::ShaderStageFlags,
    pub immediate_size: u32,
    pub color_outputs: u32,
    pub resources: &'static [ResourceUse],
}

/// 一个编译好的 shader 模块。
#[derive(Debug)]
pub(crate) struct Shader {
    pub name: &'static str,
    /// SPIR-V 小端字节（不保证 4 字节对齐）。
    pub spv: &'static [u8],
    pub entries: &'static [EntryAbi],
}

impl Shader {
    pub(crate) fn entry(&self, name: &str) -> Option<&EntryAbi> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// 建 shader module（调用方负责销毁）。字节按小端 4B 一字重组：`include_bytes!`
    /// 不保证 u32 对齐，不能直接转型。
    ///
    /// # Errors
    /// `vkCreateShaderModule` 失败。
    pub(crate) fn create_module(&self, device: &Device) -> Result<vk::ShaderModule> {
        let words: Vec<u32> = self
            .spv
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        unsafe {
            device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
        }
        .map_err(VulkanError::from)
    }
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "生成表覆盖全部 shader；`ALL` 和只给 examples 用的条目只有测试引用"
    )
)]
mod generated {
    use super::{vk, ArrayShape, DescKind, EntryAbi, ResourceUse, Shader};

    include!(concat!(env!("OUT_DIR"), "/shader_abi.rs"));
}

pub(crate) use generated::*;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ash_shader_compiler::{
        compile_entry_file, discover_shader_entries, locate_spirv_val, words_to_bytes,
        ShaderArrayShape, ShaderDescKind, ShaderStageKind,
    };

    use super::*;

    fn map_stage(stage: ShaderStageKind) -> vk::ShaderStageFlags {
        match stage {
            ShaderStageKind::Vertex => vk::ShaderStageFlags::VERTEX,
            ShaderStageKind::Fragment => vk::ShaderStageFlags::FRAGMENT,
            ShaderStageKind::Compute => vk::ShaderStageFlags::COMPUTE,
        }
    }

    fn map_desc_kind(kind: ShaderDescKind) -> DescKind {
        match kind {
            ShaderDescKind::UniformBuffer => DescKind::UniformBuffer,
            ShaderDescKind::StorageBuffer => DescKind::StorageBuffer,
            ShaderDescKind::SampledImage => DescKind::SampledImage,
            ShaderDescKind::StorageImage => DescKind::StorageImage,
            ShaderDescKind::Sampler => DescKind::Sampler,
            ShaderDescKind::AccelerationStructure => DescKind::AccelerationStructure,
        }
    }

    fn map_array_shape(shape: ShaderArrayShape) -> ArrayShape {
        match shape {
            ShaderArrayShape::Single => ArrayShape::Single,
            ShaderArrayShape::Runtime => ArrayShape::Runtime,
        }
    }

    /// 离线对拍：运行期共享编译模块产出必须与构建期内嵌 `OUT_DIR/<stem>.spv` 及 `shader_abi::ALL` 完全一致。
    #[test]
    fn runtime_compiler_matches_build_embedded_spv_and_abi() {
        let shaders_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let common_dir = shaders_dir.join("common");
        let entries = discover_shader_entries(&shaders_dir).expect("扫描 ash_renderer/shaders");
        assert_eq!(
            entries.len(),
            ALL.len(),
            "扫描到的入口数量必须与构建期内嵌表一致"
        );
        let val_exe = locate_spirv_val();

        for file in &entries {
            let builtin = ALL
                .iter()
                .copied()
                .find(|s| s.name == file.stem)
                .unwrap_or_else(|| panic!("内嵌表缺少入口 {}", file.stem));
            let (_expanded, compiled) =
                compile_entry_file(&file.path, &common_dir, &file.stem, val_exe.as_deref())
                    .unwrap_or_else(|e| panic!("运行期重编 {} 失败: {e}", file.stem));
            let runtime_bytes = words_to_bytes(&compiled.spv_words);
            assert_eq!(
                runtime_bytes.as_slice(),
                builtin.spv,
                "[{}] 运行期编译产出的 SPIR-V 与构建期内嵌字节不一致",
                file.stem
            );
            assert_eq!(
                compiled.abi.entries.len(),
                builtin.entries.len(),
                "[{}] 反射入口数与构建期表不一致",
                file.stem
            );
            for (rt_entry, bi_entry) in compiled.abi.entries.iter().zip(builtin.entries.iter()) {
                assert_eq!(rt_entry.name, bi_entry.name);
                assert_eq!(map_stage(rt_entry.stage), bi_entry.stage);
                assert_eq!(rt_entry.immediate_size, bi_entry.immediate_size);
                assert_eq!(rt_entry.color_outputs, bi_entry.color_outputs);
                assert_eq!(rt_entry.resources.len(), bi_entry.resources.len());
                for (rt_res, bi_res) in rt_entry.resources.iter().zip(bi_entry.resources.iter()) {
                    assert_eq!(rt_res.set, bi_res.set);
                    assert_eq!(rt_res.binding, bi_res.binding);
                    assert_eq!(map_desc_kind(rt_res.kind), bi_res.kind);
                    assert_eq!(map_array_shape(rt_res.array), bi_res.array);
                }
            }
        }
    }
}
