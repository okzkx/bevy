// 每帧 UBO（352B）：字段序与 `ash_render_core::resident::tables::frame_uniforms` 布局
// 镜像及 `HOST_LAYOUT_GATE` 互证一致，描述符 range = FRAME_UBO_SIZE。
// 只读前缀字段的 pass 也导入完整定义——绑定的 UBO 恒为 352B，range 足够。
struct FrameUniforms {
    view_proj: mat4x4f,
    // 表面到光方向（dir_to_light = transform.back()；w 未用），
    // 归一化与零向量兜底见 brdf.wgsl 的 safe_light_dir
    dir_to_light: vec4f,
    ambient_color: vec4f,
    // 方向光 rgb = 线性色 × illuminance（强度已折进 rgb）
    light_color: vec4f,
    mode: u32,          // FRAME_MODE_*（frame_uniform_table.rs 同值）
    sky_enabled: u32,   // 0 关 / 1 开（关 = 背景回清屏色）
    sky_intensity: f32, // 天空整体亮度倍数（标定旋钮）
    _pad: u32,
    // clip → world 反投影矩阵（深度重建世界位置）
    inv_view_proj: mat4x4f,
    // 相机世界位置（BRDF 的 V 向量；天空的相机海拔取 y）
    camera_pos: vec4f,
    // 物理天空参数（见 sky.wgsl）。vec3 各占一个 16B 槽，w 塞配套标量：
    sky_rayleigh: vec4f, // xyz = 海平面瑞利散射系数(1/m)；w = 瑞利标高(m)
    sky_mie: vec4f,      // x = 海平面米氏散射系数(1/m)；y = 米氏标高(m)；z = 各向异性 g；w 未用
    sky_ozone: vec4f,    // xyz = 臭氧吸收系数(1/m)；w 未用
    sky_geo: vec4f,      // x = 行星半径(m)；y = 大气顶半径(m)；z = 臭氧层中心高(m)；w = 臭氧层全宽(m)
    sky_ground: vec4f,   // xyz = 地面反照率；w 未用
    sky_sun: vec4f,      // x = 太阳圆盘增益；y = 太阳角半径(rad)；zw 未用
    ibl_enabled: u32,    // 0 关 / 1 开（关 = albedo · ambient_color 常量环境光）
    ibl_mode: u32,       // 漫反射编码：0 = SH-L2 / 1 = 16 方向桶
    ibl_intensity: f32,  // IBL 强度倍数
    direct_ao_strength: f32, // 直接局部光 SSAO 接触缝压实强度（0..1，SSAO 关闭时恒 0）
    // 常量天空（物理自检开关）：xyz = 辐亮度；w = 1 开 / 0 关。
    // 开时 sky_radiance 直接返回 rgb（不受 sky_intensity 影响，自检锚点须精确）。
    sky_uniform: vec4f,
    // SCGI 合成参数：x = 注入开关（0/1）；y = bitcast<f32> gi_intensity；z = bitcast<f32> 间接高光遮蔽强度；
    // w = bitcast<f32> 相机纯几何室外天空权重（0 = 密闭无窗室内，1 = 露天，防止室内灯误判为晴空倒灌室外高光）。
    scgi: vec4u,
}

// 深度反投影：uv → shader-NDC（uv.y = 0.5 − 0.5·ndc.y 的逆变换）→ clip → world。
fn world_from_depth(uv: vec2f, depth: f32, inv_view_proj: mat4x4f) -> vec3f {
    let ndc = vec3f(uv.x * 2.0 - 1.0, 1.0 - 2.0 * uv.y, depth);
    let world = inv_view_proj * vec4f(ndc, 1.0);
    return world.xyz / world.w;
}
