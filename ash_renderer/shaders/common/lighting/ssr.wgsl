// 屏幕空间反射（SSR）跨 pass 公共定义：push 常量块与裁剪空间坐标换算。
// 步进（ssr.wgsl）与时域解析（ssr_resolve.wgsl）共享同一份 128B push 布局，由 HOST_LAYOUT_GATE 互证。

struct PushSsr {
    full_w: u32,
    full_h: u32,
    half_w: u32,
    half_h: u32,
    steps: u32,
    _pad0: u32,
    max_t: f32,
    thickness: f32,
    roughness_cutoff: f32,
    edge_fade: f32,
    intensity: f32,
    _pad1: u32,
    prev_view_proj: mat4x4f,
    jitter: vec2f,
    temporal_weight: f32,
    _pad2: f32,
}

// 裁剪空间坐标 → 屏幕 uv（调用方复用已投影好的 clip，避免循环内重复做 mat4×vec4）。
fn clip_to_uv(clip: vec4f) -> vec2f {
    let ndc = clip.xy / clip.w;
    return vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
}

// 透视投影下的视距（clip.w，即 view_proj 第 4 行与齐次世界坐标点积）。
fn world_view_w(view_proj: mat4x4f, world_pos: vec3f) -> f32 {
    let row = vec4f(view_proj[0].w, view_proj[1].w, view_proj[2].w, view_proj[3].w);
    return dot(row, vec4f(world_pos, 1.0));
}
