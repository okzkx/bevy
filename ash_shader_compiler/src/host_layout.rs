//! 跨端布局守卫：把 WGSL 结构体 span、宿主缓冲尺寸与关键字段偏移钉死在编译与热重载两条路径上。

use crate::error::ShaderCompileError;

/// 单条跨端布局守卫。
pub struct HostLayoutGate {
    /// 可选 shader stem 过滤（`None` 匹配所有定义该 struct 的 shader；`Some(stem)` 消歧同名不同布局）。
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

/// 跨端布局互证表：全仓与宿主打包/回读逐字节同源的 SSBO 记录、UBO 与关键 push 块。
///
/// 坑：WGSL 成员对齐（如 `vec3<u32>` 对齐 16）会把步长撑得比宿主打包大，导致材质/对象槽
/// 全体错位。尾字节填充类 UBO（如 `BloomParams` WGSL 24B vs 宿主 32B）通过 `wgsl_span` 与
/// `host_size` 区分，既防误报也防宿主缓冲小于 shader 读取跨度。
pub const HOST_LAYOUT_GATE: &[HostLayoutGate] = &[
    // ---- 常驻表与 GPU-Driven SSBO 记录 ----
    HostLayoutGate {
        stem: None,
        name: "MaterialRecord",
        wgsl_span: 80,
        host_size: 80,
        fields: &[
            ("base_color", 0),
            ("metallic", 16),
            ("perceptual_roughness", 20),
            ("reflectance", 24),
            ("tex_emissive", 28),
            ("tex_base_color", 32),
            ("tex_normal", 36),
            ("tex_metallic_roughness", 40),
            ("tex_occlusion", 44),
            ("sampler_index", 48),
            ("alpha_mode", 52),
            ("alpha_cutoff", 56),
            ("flags", 60),
            ("emissive", 64),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "ObjectRecord",
        wgsl_span: 48,
        host_size: 48,
        fields: &[
            ("first_index", 0),
            ("index_count", 4),
            ("vertex_base", 8),
            ("material_index", 12),
            ("aabb_min", 16),
            ("aabb_max", 32),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "LightRecord",
        wgsl_span: 64,
        host_size: 64,
        fields: &[
            ("pos_radius", 0),
            ("color_intensity", 16),
            ("flags", 32),
            ("cos_inner", 36),
            ("cos_outer", 40),
            ("dir", 48),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "LodEntry",
        wgsl_span: 12,
        host_size: 12,
        fields: &[("first_index", 0), ("index_count", 4), ("vertex_base", 8)],
    },
    HostLayoutGate {
        stem: None,
        name: "IndirectCommand",
        wgsl_span: 20,
        host_size: 20,
        fields: &[
            ("index_count", 0),
            ("instance_count", 4),
            ("first_index", 8),
            ("vertex_offset", 12),
            ("first_instance", 16),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "TlasInstance",
        wgsl_span: 64,
        host_size: 64,
        fields: &[],
    },
    HostLayoutGate {
        stem: None,
        name: "ClusterRecord",
        wgsl_span: 68,
        host_size: 68,
        fields: &[("count", 0), ("indices", 4)],
    },
    // ---- SCGI 表面缓存 GPU 记录 ----
    HostLayoutGate {
        stem: None,
        name: "PatchGeometry",
        wgsl_span: 32,
        host_size: 32,
        fields: &[("position", 0), ("normal", 16)],
    },
    HostLayoutGate {
        stem: None,
        name: "PatchIrradiance",
        wgsl_span: 64,
        host_size: 64,
        fields: &[("l0", 0), ("l1x", 16), ("l1y", 32), ("l1z", 48)],
    },
    HostLayoutGate {
        stem: None,
        name: "PatchStatistics",
        wgsl_span: 48,
        host_size: 48,
        fields: &[
            ("mean", 0),
            ("variance", 16),
            ("state", 32),
            ("request", 36),
            ("update_count", 40),
            ("heartbeat", 44),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "LightSample",
        wgsl_span: 64,
        host_size: 64,
        fields: &[
            ("hit_pos", 0),
            ("hit_normal", 16),
            ("albedo", 32),
            ("info", 48),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "EmissiveTriangle",
        wgsl_span: 64,
        host_size: 64,
        fields: &[("p0", 0), ("e1", 16), ("e2", 32), ("emissive", 48)],
    },
    HostLayoutGate {
        stem: None,
        name: "BounceRequest",
        wgsl_span: 48,
        host_size: 48,
        fields: &[("cell", 0), ("position", 16), ("normal", 32)],
    },
    // ---- 全仓宿主打包 UBO ----
    HostLayoutGate {
        stem: None,
        name: "FrameUniforms",
        wgsl_span: 352,
        host_size: 352,
        fields: &[
            ("view_proj", 0),
            ("dir_to_light", 64),
            ("ambient_color", 80),
            ("light_color", 96),
            ("mode", 112),
            ("sky_enabled", 116),
            ("sky_intensity", 120),
            ("inv_view_proj", 128),
            ("camera_pos", 192),
            ("sky_rayleigh", 208),
            ("sky_mie", 224),
            ("sky_ozone", 240),
            ("sky_geo", 256),
            ("sky_ground", 272),
            ("sky_sun", 288),
            ("ibl_enabled", 304),
            ("ibl_mode", 308),
            ("ibl_intensity", 312),
            ("sky_uniform", 320),
            ("scgi", 336),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "ShadowUniforms",
        wgsl_span: 800,
        host_size: 800,
        fields: &[
            ("cascade_view_proj", 0),
            ("planes", 256),
            ("splits", 640),
            ("camera_forward", 656),
            ("camera_pos", 672),
            ("map_size", 688),
            ("texel_world", 704),
            ("inv_span", 720),
            ("pcss_params", 736),
            ("contact_params", 752),
            ("debug_params", 768),
            ("screen_params", 784),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "GiUniforms",
        wgsl_span: 320,
        host_size: 320,
        fields: &[
            ("prev_view_proj", 0),
            ("target_pos", 64),
            ("volume", 80),
            ("cascade_offsets", 96),
            ("ring", 224),
            ("frame", 240),
            ("estimation", 256),
            ("estimation_f", 272),
            ("estimation_l", 288),
            ("scene_gate", 304),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "ClusterParams",
        wgsl_span: 160,
        host_size: 160,
        fields: &[
            ("view_proj", 0),
            ("inv_view_proj", 64),
            ("near", 128),
            ("far", 132),
            ("tiles_x", 136),
            ("tiles_y", 140),
            ("slices", 144),
            ("light_count", 148),
            ("extent_w", 152),
            ("extent_h", 156),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "ExposureParams",
        wgsl_span: 48,
        host_size: 48,
        fields: &[
            ("mode", 0),
            ("tiles_x", 4),
            ("tiles_y", 8),
            ("key", 16),
            ("min_scale", 20),
            ("max_scale", 24),
            ("rate_brighten", 28),
            ("rate_darken", 32),
            ("dt", 36),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "BloomParams",
        wgsl_span: 24,
        host_size: 32,
        fields: &[
            ("strength", 0),
            ("enabled", 4),
            ("tonemap", 8),
            ("curve", 12),
            ("gain", 16),
            ("tonemap_strength", 20),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "ColorGradingParams",
        wgsl_span: 96,
        host_size: 96,
        fields: &[
            ("active_mix", 0),
            ("strength", 4),
            ("contrast", 8),
            ("pivot", 12),
            ("saturation", 16),
            ("ev_log2", 20),
            ("lgg_active", 24),
            ("lift", 32),
            ("gamma", 48),
            ("gain", 64),
            ("wb_gain", 80),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "SmaaInfo",
        wgsl_span: 32,
        host_size: 32,
        fields: &[("rt_metrics", 0), ("flags", 16)],
    },
    // ---- 关键多字段 push constant 块（宿主按偏移手工打包）----
    HostLayoutGate {
        stem: Some("cull"),
        name: "PushCull",
        wgsl_span: 112,
        host_size: 112,
        fields: &[("planes", 0), ("bound", 96), ("main_cull", 100)],
    },
    HostLayoutGate {
        stem: Some("occlusion"),
        name: "PushOcclusion",
        wgsl_span: 80,
        host_size: 80,
        fields: &[("view_proj", 0), ("screen", 64), ("bound", 72)],
    },
    HostLayoutGate {
        stem: Some("lod_select"),
        name: "PushLod",
        wgsl_span: 96,
        host_size: 96,
        fields: &[
            ("view_proj", 0),
            ("screen", 64),
            ("bound", 72),
            ("threshold", 76),
            ("hysteresis", 80),
        ],
    },
    HostLayoutGate {
        stem: Some("ssao"),
        name: "PushSsao",
        wgsl_span: 32,
        host_size: 32,
        fields: &[
            ("full_w", 0),
            ("full_h", 4),
            ("radius_m", 8),
            ("bias", 12),
            ("intensity", 16),
            ("steps", 20),
            ("frame", 24),
            ("flags", 28),
        ],
    },
    HostLayoutGate {
        stem: Some("ssao_upsample"),
        name: "PushUpsample",
        wgsl_span: 16,
        host_size: 16,
        fields: &[("full_w", 0), ("full_h", 4), ("sigma", 8)],
    },
    HostLayoutGate {
        stem: Some("upsample"),
        name: "PushUpsample",
        wgsl_span: 24,
        host_size: 24,
        fields: &[
            ("low_w", 0),
            ("low_h", 4),
            ("full_w", 8),
            ("full_h", 12),
            ("mode", 16),
        ],
    },
    HostLayoutGate {
        stem: None,
        name: "PushSsr",
        wgsl_span: 128,
        host_size: 128,
        fields: &[
            ("full_w", 0),
            ("half_w", 8),
            ("steps", 16),
            ("max_t", 24),
            ("intensity", 40),
            ("prev_view_proj", 48),
            ("jitter", 112),
            ("temporal_weight", 120),
        ],
    },
    HostLayoutGate {
        stem: Some("prefilter"),
        name: "PushPrefilter",
        wgsl_span: 8,
        host_size: 8,
        fields: &[("perceptual_roughness", 0), ("sample_count", 4)],
    },
    HostLayoutGate {
        stem: Some("color_scope"),
        name: "ColorScopePush",
        wgsl_span: 8,
        host_size: 8,
        fields: &[("frame_index", 0), ("ev_log2", 4)],
    },
    HostLayoutGate {
        stem: Some("overlay_draw"),
        name: "PushParams",
        wgsl_span: 16,
        host_size: 16,
        fields: &[("screen_size", 0), ("tex_index", 8), ("sampler_index", 12)],
    },
    HostLayoutGate {
        stem: Some("shadow_build"),
        name: "PushShadowBuild",
        wgsl_span: 24,
        host_size: 24,
        fields: &[
            ("count", 0),
            ("compact", 4),
            ("dirty_mask", 8),
            ("mask_cascades", 12),
            ("min_caster_texels", 16),
            ("backface_culling", 20),
        ],
    },
    HostLayoutGate {
        stem: Some("ray_debug"),
        name: "PushDebug",
        wgsl_span: 16,
        host_size: 16,
        fields: &[("width", 0), ("height", 4), ("view", 8)],
    },
    HostLayoutGate {
        stem: Some("tlas_build"),
        name: "PushTlasBuild",
        wgsl_span: 8,
        host_size: 8,
        fields: &[("count", 0), ("mask_alpha_test", 4)],
    },
];

/// 检查模块内所有命中的跨端结构体布局；若传入 `gate_hits`，顺带记录命中位供构建期全量复检。
pub fn check_host_layout(
    module: &naga::Module,
    stem: &str,
    mut gate_hits: Option<&mut [bool]>,
) -> Result<(), ShaderCompileError> {
    for (_, ty) in module.types.iter() {
        let Some(name) = &ty.name else { continue };
        let naga::TypeInner::Struct { members, span } = &ty.inner else {
            continue;
        };
        for (idx, gate) in HOST_LAYOUT_GATE.iter().enumerate() {
            if gate.name != name {
                continue;
            }
            if gate.stem.is_some_and(|s| s != stem) {
                continue;
            }
            if let Some(hits) = gate_hits.as_deref_mut()
                && idx < hits.len()
            {
                hits[idx] = true;
            }
            if gate.wgsl_span > gate.host_size {
                return Err(ShaderCompileError::HostLayoutViolation {
                    stem: stem.to_owned(),
                    message: format!(
                        "HOST_LAYOUT_GATE 配置非法：{name} wgsl_span={}B > host_size={}B",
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
    Ok(())
}

/// 确认全量构建时 `HOST_LAYOUT_GATE` 里每一条都被至少一个入口命中，防止结构体改名后静默绕过。
pub fn check_all_gates_hit(gate_hits: &[bool]) -> Result<(), ShaderCompileError> {
    for (gate, &hit) in HOST_LAYOUT_GATE.iter().zip(gate_hits.iter()) {
        if !hit {
            return Err(ShaderCompileError::UnusedHostLayoutGate {
                name: gate.name,
                stem: gate.stem,
            });
        }
    }
    Ok(())
}
