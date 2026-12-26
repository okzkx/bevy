//! 跨端布局守卫校验引擎：零业务类型硬编码，接收各渲染子包自声明并汇总的 `&[HostLayoutGate]`
//! 切片，把 WGSL 结构体 span、宿主缓冲尺寸与关键字段偏移钉死在启动加载与运行期热重载两条路径上。

use crate::error::ShaderCompileError;

/// 单条跨端布局守卫（由各渲染子包就近自声明，顶层 `registry` 编译期扁平汇总）。
#[derive(Clone, Copy, Debug)]
pub struct HostLayoutGate {
    /// 可选 shader stem 过滤（`None` 匹配所有定义该 struct 的 shader；`Some(stem)` 消歧同名不同布局，
    /// 且单文件编译该 `stem` 时必须命中）。
    pub stem: Option<&'static str>,
    /// WGSL 结构体名。
    pub name: &'static str,
    /// naga 算出的 WGSL 结构体精确字节跨度（span）。
    pub wgsl_span: u32,
    /// 宿主实际分配/打包的缓冲字节数（允许尾字节填充，须 `wgsl_span <= host_size`）。
    pub host_size: u32,
    /// 关键字段 `(wgsl 字段名, 预期字节偏移)`，拦截字段重排与隐式对齐漂移。
    pub fields: &'static [(&'static str, u32)],
}

/// 检查模块内所有命中的跨端结构体布局；并校验全部声明了 `gate.stem == Some(stem)` 的专属守卫
/// 均已在本模块命中，防止单文件编译或热重载时通过改结构体名静默绕过校验。
pub fn check_host_layout(
    module: &naga::Module,
    stem: &str,
    gates: &[HostLayoutGate],
    mut gate_hits: Option<&mut [bool]>,
) -> Result<(), ShaderCompileError> {
    let mut matched = vec![false; gates.len()];
    for (_, ty) in module.types.iter() {
        let Some(name) = &ty.name else { continue };
        let naga::TypeInner::Struct { members, span } = &ty.inner else {
            continue;
        };
        for (idx, gate) in gates.iter().enumerate() {
            if gate.name != name {
                continue;
            }
            if gate.stem.is_some_and(|s| s != stem) {
                continue;
            }
            matched[idx] = true;
            if let Some(hits) = gate_hits.as_deref_mut()
                && idx < hits.len()
            {
                hits[idx] = true;
            }
            if gate.wgsl_span > gate.host_size {
                return Err(ShaderCompileError::HostLayoutViolation {
                    stem: stem.to_owned(),
                    message: format!(
                        "HostLayoutGate 配置非法：{name} wgsl_span={}B > host_size={}B",
                        gate.wgsl_span, gate.host_size
                    ),
                });
            }
            if *span != gate.wgsl_span {
                return Err(ShaderCompileError::HostLayoutViolation {
                    stem: stem.to_owned(),
                    message: format!(
                        "WGSL 结构体 {name} 跨端布局破缺：naga span {span}B ≠ 预期 {}B（宿主缓冲 {}B）——成员对齐或字段变更导致布局漂移（垫尾用标量 u32，不用 vec3/vec4）",
                        gate.wgsl_span, gate.host_size
                    ),
                });
            }
            for &(field_name, expected_offset) in gate.fields {
                let Some(member) = members
                    .iter()
                    .find(|m| m.name.as_deref() == Some(field_name))
                else {
                    return Err(ShaderCompileError::HostLayoutViolation {
                        stem: stem.to_owned(),
                        message: format!(
                            "WGSL 结构体 {name} 缺少字段 `{field_name}`（宿主偏移守卫未命中）"
                        ),
                    });
                };
                if member.offset != expected_offset {
                    return Err(ShaderCompileError::HostLayoutViolation {
                        stem: stem.to_owned(),
                        message: format!(
                            "WGSL 结构体 {name}.{field_name} 偏移破缺：naga 偏移 {}B ≠ 宿主预期 {expected_offset}B",
                            member.offset
                        ),
                    });
                }
            }
        }
    }
    for (idx, gate) in gates.iter().enumerate() {
        if gate.stem == Some(stem) && !matched[idx] {
            return Err(ShaderCompileError::HostLayoutViolation {
                stem: stem.to_owned(),
                message: format!(
                    "专属跨端布局守卫 `{}`（stem=`{stem}`）未在本模块命中：请勿私自重命名或删改该结构体",
                    gate.name
                ),
            });
        }
    }
    Ok(())
}

/// 确认全目录加载或热重载复检时，守卫表内每一条都被至少一个入口命中，防止结构体改名后静默绕过。
pub fn check_all_gates_hit(
    gates: &[HostLayoutGate],
    gate_hits: &[bool],
) -> Result<(), ShaderCompileError> {
    if gate_hits.len() != gates.len() {
        return Err(ShaderCompileError::HostLayoutViolation {
            stem: "<all>".to_owned(),
            message: format!(
                "跨端布局守卫命中表长度不一致：got {} != expected {}",
                gate_hits.len(),
                gates.len()
            ),
        });
    }
    for (gate, &hit) in gates.iter().zip(gate_hits.iter()) {
        if !hit {
            return Err(ShaderCompileError::UnusedHostLayoutGate {
                name: gate.name,
                stem: gate.stem,
            });
        }
    }
    Ok(())
}
