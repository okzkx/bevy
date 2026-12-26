//! 统一运行期着色器库（[`ShaderLibrary`] + [`RuntimeShader`]）：
//! 取代旧双轨“编译期静态表 + 运行期覆盖层”，启动加载与保存热重载共用同一套按 `stem` 索引的
//! 着色器库，支持按内容哈希读写本地磁盘缓存与多核并行编译。

use std::collections::HashMap;
use std::path::Path;

use ash::{vk, Device};
use ash_shader_compiler::{
    check_all_gates_hit as check_compiler_gates_hit, load_shaders_from_dir, CompiledShader,
    HostLayoutGate, LoadDirStats, LoadedShaderDir, ReflectedEntry, ReflectedResource,
    ShaderArrayShape, ShaderCompileError, ShaderDescKind, ShaderStageKind,
};

use crate::error::{Result, VulkanError};

use super::set_layout::DescKind;
use super::shader_abi::{ArrayShape, ResourceUse};
use super::shader_dependency_graph::ShaderDependencyGraph;

/// 运行期反射出的单个着色器入口点。
#[derive(Clone, Debug)]
pub struct RuntimeEntryAbi {
    pub name: String,
    pub stage: vk::ShaderStageFlags,
    pub immediate_size: u32,
    pub color_outputs: u32,
    pub resources: Vec<ResourceUse>,
}

/// 单个已编译并完成反射的着色器模块（SPIR-V 32 位词流 + 逐入口 ABI 表 + 布局守卫命中位图）。
#[derive(Clone, Debug)]
pub struct RuntimeShader {
    pub name: String,
    pub spv_words: Vec<u32>,
    pub entries: Vec<RuntimeEntryAbi>,
    pub gate_hits: Vec<bool>,
}

impl RuntimeShader {
    /// 从共享编译器 [`CompiledShader`] 与可选守卫命中位图转换成渲染器内部运行期着色器结构。
    #[must_use]
    pub fn from_compiled(compiled: CompiledShader) -> Self {
        Self::from_compiled_with_gates(compiled, Vec::new())
    }

    /// 从共享编译器 [`CompiledShader`] 与布局守卫命中位图转换（供目录加载与热重载全量复检使用）。
    #[must_use]
    pub fn from_compiled_with_gates(compiled: CompiledShader, gate_hits: Vec<bool>) -> Self {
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
            gate_hits,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn entry(&self, name: &str) -> Option<&RuntimeEntryAbi> {
        self.entries.iter().find(|e| e.name == name)
    }

    #[must_use]
    pub fn entries(&self) -> &[RuntimeEntryAbi] {
        &self.entries
    }

    /// 创建 Vulkan `VkShaderModule`（调用方负责销毁）。
    ///
    /// # Errors
    /// `vkCreateShaderModule` 失败。
    pub fn create_module(&self, device: &Device) -> Result<vk::ShaderModule> {
        unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(&self.spv_words),
                None,
            )
        }
        .map_err(VulkanError::from)
    }
}

/// 统一着色器库：按入口 `stem` 存放全部已校验着色器模块，供建管线、热重载与离线契约单测共享。
#[derive(Clone, Debug, Default)]
pub struct ShaderLibrary {
    entries: HashMap<String, RuntimeShader>,
    load_stats: LoadDirStats,
}

impl ShaderLibrary {
    /// 从外部 `shaders/` 目录并行加载全部着色器（命中磁盘缓存秒读、未命中并行编译并写回），
    /// 同时顺手构建公共片段反向依赖图，避免启动期重复扫描目录。
    pub fn load_from_dir(
        shaders_dir: &Path,
        cache_dir: Option<&Path>,
        val_exe: Option<&Path>,
        gates: &[HostLayoutGate],
    ) -> std::result::Result<(Self, ShaderDependencyGraph), ShaderCompileError> {
        let loaded = load_shaders_from_dir(shaders_dir, cache_dir, val_exe, gates)?;
        Ok(Self::from_loaded_dir(shaders_dir, loaded))
    }

    /// 离线测试辅助：按指定跨端布局守卫加载本仓库 `ash_renderer/shaders/`。
    pub fn load_repo_shaders_with_gates(
        gates: &[HostLayoutGate],
    ) -> std::result::Result<Self, ShaderCompileError> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let shaders_dir = root.join("shaders");
        let cache_dir = root.join(".temp").join("shader_cache");
        let val_exe = ash_shader_compiler::locate_spirv_val();
        let (lib, _) =
            Self::load_from_dir(&shaders_dir, Some(&cache_dir), val_exe.as_deref(), gates)?;
        Ok(lib)
    }

    /// 离线测试辅助：加载本仓库 `ash_renderer/shaders/`（不传跨包布局守卫，供单包 ABI 测试缓存）。
    pub fn load_repo_shaders() -> std::result::Result<Self, ShaderCompileError> {
        Self::load_repo_shaders_with_gates(&[])
    }

    /// 从已完成加载的 [`LoadedShaderDir`] 组装着色器库与反向依赖图。
    #[must_use]
    pub fn from_loaded_dir(
        shaders_dir: &Path,
        loaded: LoadedShaderDir,
    ) -> (Self, ShaderDependencyGraph) {
        let graph = ShaderDependencyGraph::from_loaded(shaders_dir, &loaded);
        let stats = loaded.stats;
        let mut entries = HashMap::with_capacity(loaded.shaders.len());
        for item in loaded.shaders {
            entries.insert(
                item.stem,
                RuntimeShader::from_compiled_with_gates(item.compiled, item.gate_hits),
            );
        }
        (
            Self {
                entries,
                load_stats: stats,
            },
            graph,
        )
    }

    /// 汇总当前着色器库中所有模块的 `gate_hits` 并核对全部 `gates` 均至少命中一次
    /// （供运行期热重载在候选库上复检公共结构体未被改名绕过）。
    pub fn check_all_gates_hit(
        &self,
        gates: &[HostLayoutGate],
    ) -> std::result::Result<(), ShaderCompileError> {
        let mut combined = vec![false; gates.len()];
        for shader in self.entries.values() {
            for (dst, &hit) in combined.iter_mut().zip(shader.gate_hits.iter()) {
                *dst |= hit;
            }
        }
        check_compiler_gates_hit(gates, &combined)
    }

    /// 按逻辑名查询着色器模块；缺失时返回明确初始化错误。
    ///
    /// # Errors
    /// 着色器库中不存在该 `stem`。
    pub fn get(&self, stem: &str) -> Result<&RuntimeShader> {
        self.entries.get(stem).ok_or_else(|| {
            VulkanError::Init(format!(
                "着色器库缺少入口 `{stem}`（请检查外部 shaders/ 目录是否完整）"
            ))
        })
    }

    /// 安装或替换一个着色器模块。
    pub fn insert(&mut self, shader: RuntimeShader) {
        self.entries.insert(shader.name.clone(), shader);
    }

    /// 批量合并一组着色器模块（热重载后写回）。
    pub fn extend_from(&mut self, shaders: impl IntoIterator<Item = RuntimeShader>) {
        for shader in shaders {
            self.insert(shader);
        }
    }

    /// 遍历库内全部着色器模块。
    pub fn iter(&self) -> impl Iterator<Item = &RuntimeShader> {
        self.entries.values()
    }

    /// 最近一次全目录加载的缓存命中与耗时统计。
    #[must_use]
    pub fn load_stats(&self) -> LoadDirStats {
        self.load_stats
    }

    /// 当前库内全部着色器 stem 清单（排序返回）。
    #[must_use]
    pub fn stems(&self) -> Vec<String> {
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

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static CACHE_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn loads_repo_shaders_with_disk_cache_cold_then_warm_hit() {
        let shaders_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders");
        let seq = CACHE_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let cache_dir = std::env::temp_dir().join(format!(
            "ash_shader_lib_test_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = std::fs::remove_dir_all(&cache_dir);

        // 冷缓存并行加载（不依赖外部 spirv-val，仅测库加载与缓存命中逻辑）
        let (cold_lib, cold_graph) =
            ShaderLibrary::load_from_dir(&shaders_dir, Some(&cache_dir), None, &[])
                .expect("冷缓存加载仓库着色器目录");
        assert!(cold_lib.len() >= 60);
        assert_eq!(cold_lib.len(), cold_graph.entry_count());
        assert_eq!(cold_lib.load_stats().cache_hits, 0);
        assert_eq!(cold_lib.load_stats().compiled_count, cold_lib.len());
        assert!(cold_lib.get("present_tonemap").is_ok());
        assert!(cold_lib.get("definitely_missing_shader").is_err());

        // 二次热缓存加载：100% 命中磁盘缓存，零重编
        let (warm_lib, warm_graph) =
            ShaderLibrary::load_from_dir(&shaders_dir, Some(&cache_dir), None, &[])
                .expect("热缓存加载仓库着色器目录");
        assert_eq!(warm_lib.len(), cold_lib.len());
        assert_eq!(warm_graph.entry_count(), cold_graph.entry_count());
        assert_eq!(warm_lib.load_stats().cache_hits, warm_lib.len());
        assert_eq!(warm_lib.load_stats().compiled_count, 0);

        let _ = std::fs::remove_dir_all(&cache_dir);
    }
}
