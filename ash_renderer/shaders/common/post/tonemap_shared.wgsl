// 校色链的曲线输入公共片段：Bloom 叠加 + 自动曝光倍数 + 曝光偏移 EV。
//
// present_tonemap 与 color_scope 共用同一条式子，保证颜色校验面板 B 域与主色调映射一致。
// 本文件只放结构与纯函数，@group/@binding 留在各入口，由 `ash_shader_compiler` 展开 `// #import`。
//
// 口径（与 `ash_render_base::post::config::color_scope` 常量定义一致）：
//   B 域 = (hdr + bloom * strength) * exposure_scale * exp2(ev)
// 乘法顺序固定为先乘 bloom 强度、再加 hdr、再乘曝光倍数；`ev = 0` 时逐位恒等。

// Bloom 参数 UBO（32B，前 6 个 f32 有效；字段序见 `ash_render_base::post::config::bloom`）。
struct BloomParams {
    strength: f32,
    enabled: f32,
    tonemap: f32,
    curve: f32,
    gain: f32,
    // 校色强度（0…=1）：曲线末端 mix，1 = 完整曲线（默认），0 = 曝光后线性钳位。
    tonemap_strength: f32,
}

// 曝光状态 buffer 的第 0 个 vec4f：(adapted_log2, scale, avg_log2, 1)。
// scale <= 0 表示该槽还没被曝光段写过（或调试显示模式的中性状态），按 1 处理。
fn exposure_scale_of(state: vec4f) -> f32 {
    return select(1.0, state.y, state.y > 0.0);
}

// 曲线输出与"曝光后线性钳位"按校色强度混合。
// `strength >= 1` 时直接返回曲线结果，避免 `mix(x, y, 1)` 的浮点末位舍入偏差。
fn apply_tonemap_strength(linear: vec3f, mapped: vec3f, params: BloomParams) -> vec3f {
    let t = clamp(params.tonemap_strength, 0.0, 1.0);
    if (t >= 1.0) {
        return mapped;
    }
    return mix(clamp(linear, vec3f(0.0), vec3f(1.0)), mapped, t);
}

// 曲线输入色。`bloom` 是 Bloom 采样值（未乘强度），`params` 提供叠加系数；
// `ev` 是校色 EV 偏移（TOD/手调；关校色时调用方传 0）。
fn tonemap_input_color(
    hdr: vec3f,
    bloom: vec3f,
    params: BloomParams,
    exposure_scale: f32,
    ev: f32,
) -> vec3f {
    return (hdr + bloom * params.strength) * exposure_scale * exp2(ev);
}
