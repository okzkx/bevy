// shadow UBO（800B）：字段序与 src/render/passes/shadow/resources/uniforms.rs 的
// ShadowUniformsLayout 逐字节同源，尺寸以 SHADOW_UBO_SIZE 为准。
struct ShadowUniforms {
    cascade_view_proj: array<mat4x4f, 4>,
    // 4 cascade × 6 视锥平面（供独立 shadow_build 单趟剔除）
    planes: array<vec4f, 24>,
    splits: vec4f,
    camera_forward: vec4f,
    camera_pos: vec4f,
    // x = map_size（像素）、y = enabled（0/1）、z = c0 当前帧槽层号（0/1）、w = 有效 shadow_distance（米）
    map_size: vec4f,
    // 逐级联 texel 世界边长（米）/ 1÷光向盒深（米 → NDC 深度）
    texel_world: vec4f,
    inv_span: vec4f,
    // x = tan(sun_angular_radius)、y = blocker_taps、z = pcf_taps、w = flags_bits
    // flags: bit0 = pcss_enabled, bit1 = smooth_cascade_blend, bit2 = transparent_receive, bit3 = rt_backend
    pcss_params: vec4f,
    // x = contact_enabled（0/1）、y = contact_steps、z = contact_length（米）、w = contact_thickness（米）
    contact_params: vec4f,
    // x = debug_mode（0=关,1=Cascades,2=Mask,3=MapSlice）、y = debug_slice（0..3）、z = frame_index、w = 保留
    debug_params: vec4f,
    // x = screen_width、y = screen_height、z = camera_near、w = 保留
    screen_params: vec4f,
}

// 阴影深度写入 pass 的级联序号 push 常量（shadow_write 与 shadow_write_mask 共用）。
struct PushShadow {
    cascade: u32,
}
