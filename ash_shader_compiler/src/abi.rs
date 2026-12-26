//! 着色器 ABI 反射数据结构（纯 Rust、零 Vulkan/Bevy 依赖）。

use crate::error::ShaderCompileError;

/// 着色器入口所属阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderStageKind {
    Vertex,
    Fragment,
    Compute,
}

/// 入口实际访问到的描述符种类（与 `ash_renderer` 的 `DescKind` 一一对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderDescKind {
    UniformBuffer,
    StorageBuffer,
    SampledImage,
    StorageImage,
    Sampler,
    AccelerationStructure,
}

/// 绑定变量的数组形态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderArrayShape {
    /// 非数组单资源。
    Single,
    /// 运行期长度的 `binding_array<T>`（bindless 表）。
    Runtime,
}

/// 入口实际读写/查询到的单个 `@group/@binding` 资源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReflectedResource {
    pub set: u32,
    pub binding: u32,
    pub kind: ShaderDescKind,
    pub array: ShaderArrayShape,
}

/// 单个入口点的反射摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectedEntry {
    pub name: String,
    pub stage: ShaderStageKind,
    pub immediate_size: u32,
    pub color_outputs: u32,
    pub resources: Vec<ReflectedResource>,
}

/// 单个 WGSL 模块反射出的完整 ABI 信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectedShader {
    pub name: String,
    pub entries: Vec<ReflectedEntry>,
}

/// 从已通过校验的 `naga::Module` 反射逐入口点资源使用与 push 大小。
/// 只记录入口真正读写/查询过的全局量——声明了没用的 binding 不进表。
pub fn reflect_abi(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    stem: &str,
) -> Result<ReflectedShader, ShaderCompileError> {
    let mut entries = Vec::with_capacity(module.entry_points.len());
    for (index, entry) in module.entry_points.iter().enumerate() {
        let stage = match entry.stage {
            naga::ShaderStage::Vertex => ShaderStageKind::Vertex,
            naga::ShaderStage::Fragment => ShaderStageKind::Fragment,
            naga::ShaderStage::Compute => ShaderStageKind::Compute,
            other => {
                return Err(ShaderCompileError::UnsupportedAbi {
                    stem: stem.to_owned(),
                    message: format!("入口 {} 的阶段 {other:?} 未接入 ABI 表", entry.name),
                });
            }
        };
        let uses = info.get_entry_point(index);
        let mut resources: Vec<ReflectedResource> = Vec::new();
        let mut immediate_size = 0u32;
        for (handle, var) in module.global_variables.iter() {
            if uses[handle].is_empty() {
                continue;
            }
            if var.space == naga::AddressSpace::Immediate {
                immediate_size = module.types[var.ty].inner.size(module.to_ctx());
                continue;
            }
            let Some(binding) = &var.binding else {
                continue;
            };
            let (kind, array) = resource_kind(module, var, stem)?;
            resources.push(ReflectedResource {
                set: binding.group,
                binding: binding.binding,
                kind,
                array,
            });
        }
        resources.sort_by_key(|r| (r.set, r.binding));
        let color_outputs = fragment_color_outputs(module, entry, stem)?;
        entries.push(ReflectedEntry {
            name: entry.name.clone(),
            stage,
            immediate_size,
            color_outputs,
            resources,
        });
    }
    Ok(ReflectedShader {
        name: stem.to_owned(),
        entries,
    })
}

/// 片段着色器入口实际输出的 `@location(N)` 颜色目标数量（无 FS 输出或非片段阶段返回 0），
/// 并严格校验输出 `@location` 为从 `0` 开始的连续区间 `0..count`。
fn fragment_color_outputs(
    module: &naga::Module,
    entry: &naga::EntryPoint,
    stem: &str,
) -> Result<u32, ShaderCompileError> {
    if entry.stage != naga::ShaderStage::Fragment {
        return Ok(0);
    }
    let Some(res) = &entry.function.result else {
        return Ok(0);
    };
    if let Some(naga::Binding::Location { location, .. }) = res.binding {
        if location != 0 {
            return Err(ShaderCompileError::UnsupportedAbi {
                stem: stem.to_owned(),
                message: format!(
                    "片段入口 {} 单颜色输出 @location({location}) 必须从 0 开始连续编号",
                    entry.name
                ),
            });
        }
        return Ok(1);
    }
    match &module.types[res.ty].inner {
        naga::TypeInner::Struct { members, .. } => {
            let mut locations: Vec<u32> = members
                .iter()
                .filter_map(|m| match m.binding {
                    Some(naga::Binding::Location { location, .. }) => Some(location),
                    _ => None,
                })
                .collect();
            locations.sort_unstable();
            for (expected, &actual) in locations.iter().enumerate() {
                if actual != expected as u32 {
                    return Err(ShaderCompileError::UnsupportedAbi {
                        stem: stem.to_owned(),
                        message: format!(
                            "片段入口 {} 颜色输出 @location 列表 {locations:?} 非 0..{} 连续区间",
                            entry.name,
                            locations.len()
                        ),
                    });
                }
            }
            Ok(locations.len() as u32)
        }
        _ => Ok(0),
    }
}

/// 全局量 → `(描述符种类, 数组形状)`；`binding_array` 剥一层取元素种类。
fn resource_kind(
    module: &naga::Module,
    var: &naga::GlobalVariable,
    stem: &str,
) -> Result<(ShaderDescKind, ShaderArrayShape), ShaderCompileError> {
    let (base, array) = match &module.types[var.ty].inner {
        naga::TypeInner::BindingArray { base, size } => {
            let array = match size {
                naga::ArraySize::Dynamic => ShaderArrayShape::Runtime,
                _ => {
                    return Err(ShaderCompileError::UnsupportedAbi {
                        stem: stem.to_owned(),
                        message: "定长 binding_array 未接入 ABI 表（宿主只用 runtime 长度的 bindless 表）".to_owned(),
                    });
                }
            };
            (*base, array)
        }
        _ => (var.ty, ShaderArrayShape::Single),
    };
    let kind = match var.space {
        naga::AddressSpace::Uniform => ShaderDescKind::UniformBuffer,
        naga::AddressSpace::Storage { .. } => ShaderDescKind::StorageBuffer,
        naga::AddressSpace::Handle => match &module.types[base].inner {
            naga::TypeInner::Image { class, .. } => match class {
                naga::ImageClass::Sampled { .. } | naga::ImageClass::Depth { .. } => {
                    ShaderDescKind::SampledImage
                }
                naga::ImageClass::Storage { .. } => ShaderDescKind::StorageImage,
                naga::ImageClass::External => {
                    return Err(ShaderCompileError::UnsupportedAbi {
                        stem: stem.to_owned(),
                        message: "external texture 未接入 ABI 表".to_owned(),
                    });
                }
            },
            naga::TypeInner::Sampler { .. } => ShaderDescKind::Sampler,
            naga::TypeInner::AccelerationStructure { .. } => ShaderDescKind::AccelerationStructure,
            other => {
                return Err(ShaderCompileError::UnsupportedAbi {
                    stem: stem.to_owned(),
                    message: format!("handle 空间的全局量类型 {other:?} 未接入 ABI 表"),
                });
            }
        },
        other => {
            return Err(ShaderCompileError::UnsupportedAbi {
                stem: stem.to_owned(),
                message: format!("带 @binding 的全局量地址空间 {other:?} 未接入 ABI 表"),
            });
        }
    };
    Ok((kind, array))
}
