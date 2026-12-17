// 不透明 deferred G-buffer 写入：albedo（线性反照率）+ normal（世界空间 xyz
// 直存）+ matparam（r=metallic / g=AO / b=perceptualRoughness / a=reflectance）
// + emissive（自发光，贴图 rgb × 因子）+ 深度（reverse-Z）。光照在
// gbuffer_composite.wgsl（全屏光照累积）。
//
// 材质换算（common/core/mesh.wgsl sample_surface）：metallic_roughness 贴图乘标量、
// perceptualRoughness clamp 0.045、occlusion 贴图 R 通道取 AO、emissive 贴图乘因子；
// normal map 用屏幕空间推导的 TBN 扰动世界法线（glTF 资产不保证有 TANGENT 属性）。
//
// 接口：
// - set0 b0/b1：纹理数组 + sampler 数组（runtime array，由编译器按需补 capability）。
// - set1 b0：每帧 UBO（FrameUniforms；本 pass 只用 view_proj）。
// - set2 b0/b1/b2：对象表/模型环/材质环（记录尺寸见 common/core/instance.wgsl）。
//
// alpha：不透明 pass 不带 alpha——albedo.a 恒写 1.0（背景判定看合成端的
// depth==0）。MASK 材质在本 pass 做片元裁切；混合行由透明层画
//（build_indirect 把它们的 instanceCount 置 0）。
enable wgpu_binding_array;
// #import core/mesh
// #import lighting/brdf

@group(0) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(0) @binding(1) var samplers: binding_array<sampler>;
@group(1) @binding(0) var<uniform> frame: FrameUniforms;
@group(2) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(2) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(2) @binding(2) var<storage, read> materials: array<MaterialRecord>;

// 屏幕空间余切框架（Schüler 2015）：入参为在一致控制流内预取好的位置与 UV 偏导数，
// 仅在材质确有法线贴图时计算叉乘与归一化，避免无法线贴图表面空耗 ALU。
fn cotangent_frame(n: vec3f, dp1: vec3f, dp2: vec3f, duv1: vec2f, duv2: vec2f) -> mat3x3f {
    let dp2perp = cross(dp2, n);
    let dp1perp = cross(n, dp1);
    let t = dp2perp * duv1.x + dp1perp * duv2.x;
    let b = dp2perp * duv1.y + dp1perp * duv2.y;
    let t_len2 = dot(t, t);
    let b_len2 = dot(b, b);
    let t_d = select(vec3f(0.0), t * inverseSqrt(max(t_len2, 1e-20)), t_len2 > 1e-20);
    let b_d = select(vec3f(0.0), b * inverseSqrt(max(b_len2, 1e-20)), b_len2 > 1e-20);
    return mat3x3f(t_d, b_d, n);
}

@vertex
fn vs_main(
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) color: vec4f,
    @builtin(instance_index) instance_index: u32,
) -> VsOut {
    return mesh_vertex(position, normal, uv, color, instance_index);
}

struct GBufferOut {
    @location(0) albedo: vec4f,
    @location(1) normal: vec4f,
    @location(2) matparam: vec4f,
    @location(3) emissive: vec4f,
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) is_front: bool) -> GBufferOut {
    let mat = materials[in.material];
    // 顶点色（COLOR_0）是线性乘子、含 alpha：乘在 alpha 裁切之前（glTF 语义）
    var surf = sample_surface(mat, in.uv);
    surf.albedo = surf.albedo * in.color;

    // 零法线兜底：mesh 顶点法线为 0（退化面片）时 normalize 会出 NaN。
    // 双面几何背面与负缩放镜像网格（det<0 导致绕向翻转且 cofactor 已取反）统一在 TBN 前翻正，
    // 让直接光、阴影、SSAO、SCGI 与 SSR 全链路消费一致的朝向。
    var geom_n = safe_normalize(in.world_normal, vec3f(0.0, 1.0, 0.0));
    if (!is_front) {
        geom_n = -geom_n;
    }

    // 位置与 UV 的屏幕空间导数必须在 discard 之前的一致控制流内取完，
    // 叉乘和归一化推迟到确有法线贴图时执行。
    let p_dx = dpdx(in.world_pos);
    let p_dy = dpdy(in.world_pos);
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);
    if (material_is_transparent(mat)) {
        discard;
    }
    if (mat.alpha_mode == ALPHA_MODE_MASK && surf.albedo.a < mat.alpha_cutoff) {
        discard;
    }
    var n = geom_n;
    if (mat.tex_normal != NO_TEXTURE) {
        let tbn = cotangent_frame(geom_n, p_dx, p_dy, uv_dx, uv_dy);
        let nt = textureSampleGrad(
            textures[mat.tex_normal], samplers[mat.sampler_index], in.uv, uv_dx, uv_dy).xy * 2.0 - 1.0;
        let nz = sqrt(max(0.0, 1.0 - dot(nt, nt)));
        n = safe_normalize(tbn * vec3(nt, nz), n);
    }

    return GBufferOut(
        vec4f(surf.albedo.rgb, 1.0),
        vec4f(n, 0.0),
        // a = reflectance 原值（介电体 F0 = 0.16·reflectance² 在光照端换算）
        vec4f(surf.metallic, surf.occlusion, surf.perceptual_roughness, mat.reflectance),
        // 自发光：没有 emissive 贴图/因子的材质这里就是 0
        vec4f(surf.emissive, 0.0),
    );
}
