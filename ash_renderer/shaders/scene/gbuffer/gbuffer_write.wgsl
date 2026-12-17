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

// 屏幕空间余切框架（Schüler 2015 "Normal Mapping Without a Precomputed Tangent"）：
// 由世界位置/uv 的屏幕空间导数现算 TBN，不依赖顶点 tangent。
// 坑：uv 导数为零处（平铺 UV 的整数缝、等值像素块）t=b=0，inverseSqrt(0)=inf，
// 0×inf 得 NaN（画面黑/白紊乱）——退化时 T/B 列置 0，归一化后回落几何法线。
fn cotangent_frame(n: vec3f, p: vec3f, uv: vec2f) -> mat3x3f {
    let dp1 = dpdx(p);
    let dp2 = dpdy(p);
    let duv1 = dpdx(uv);
    let duv2 = dpdy(uv);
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

    // —— 法线：几何法线为底，normal map 经 TBN 扰动。法线贴图只采 XY 重建 Z
    // （BC5 块压缩只有双通道；RGBA8 归一化切线法线的 z≥0 时重建值相同）：
    // xy*tex*2-1 展到 [-1,1]，z = sqrt(1-x²-y²)。
    // 坑：TBN 用 dpdx/dpdy，必须在一致控制流里算（所以放在 if 外）；放进分支会因
    // helper invocation 分歧得到未定义值（画面黑/白紊乱）。
    let tbn = cotangent_frame(geom_n, in.world_pos, in.uv);
    // 法线贴图的 uv 梯度也在这里取（同上：下面两个 discard 之后导数不再可信）。
    // 采样用 textureSampleGrad 显式给梯度：既能在 if 分支里合法执行，又吃到 mip /
    // 各向异性滤波。固定 level 0 会让掠射的路面、立面把高频切线法线欠采样成逐像素
    // 抖动，导致直射 NdotL 与 GGX 高光出现白盐椒点。
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);
    // —— 透明行（BLEND 族）不进 G-buffer：颜色与深度都不写，交给透明前向层混合。
    // 坑：早前此处不判，blend 表面先以不透明写进 G-buffer、透明层再叠一层，结果
    // Blend 材质看起来完全不透明（Khronos AlphaBlendModeTest 的 Blend 面板即证据）。
    // 判定复用 material_is_transparent（与透明层收集端同口径，两边不会漂移）。
    // 同样放在 TBN 导数之后：discard 会破坏 helper invocation。
    if (material_is_transparent(mat)) {
        discard;
    }
    // —— alpha 裁切（MASK）：采样 alpha = 贴图 a × factor a，低于阈值丢弃镂空片元。
    // 放在 TBN 导数之后：discard 会破坏 helper invocation，导数此前已算完。
    if (mat.alpha_mode == ALPHA_MODE_MASK && surf.albedo.a < mat.alpha_cutoff) {
        discard;
    }
    var n = geom_n;
    if (mat.tex_normal != NO_TEXTURE) {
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
