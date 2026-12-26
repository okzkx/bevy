// 网格绘制公共段（不透明 G-buffer 写入与透明前向共用）：顶点变换 + 材质
// 参数换算。导入方须声明全局 `frame: FrameUniforms`、`objects: array<ObjectRecord>`、
// `models: array<mat4x4f>`、`textures: binding_array<texture_2d<f32>>`、
// `samplers: binding_array<sampler>`。
// #import core/frame
// #import core/instance
// #import core/math

// 最小感知粗糙度下界，防止镜面高光退化；在材质换算端钳制，光照端直接使用。
const MIN_PERCEPTUAL_ROUGHNESS: f32 = 0.045;

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) world_normal: vec3f,
    @location(1) uv: vec2f,
    @location(2) @interpolate(flat) material: u32,
    @location(3) world_pos: vec3f,
    @location(4) color: vec4f,
}

// 模型的伴随余子矩阵：非均匀缩放保持法线垂直，负缩放（det < 0）会整体取反并连同绕向翻转，
// 片元段须配合 `!front_facing` 二次翻正还原可见侧朝向。
fn normal_cofactor(m: mat4x4f) -> mat3x3f {
    let a = m[0].xyz;
    let b = m[1].xyz;
    let c = m[2].xyz;
    return mat3x3f(cross(b, c), cross(c, a), cross(a, b));
}

// 实例槽 = @builtin(instance_index)：indirect 命令的 firstInstance 携带槽号
//（instanceCount=1 时 instance_index == firstInstance），按槽读 set2 常驻表。
// 正高度 viewport 直出，Y 翻转由 naga ADJUST_COORDINATE_SPACE 注入。
fn mesh_vertex(
    position: vec3f,
    normal: vec3f,
    uv: vec2f,
    color: vec4f,
    instance_index: u32,
) -> VsOut {
    let obj = objects[instance_index];
    let model = models[instance_index];
    var out: VsOut;
    let world = model * vec4f(position, 1.0);
    out.clip = frame.view_proj * world;
    out.world_pos = world.xyz;
    out.world_normal = normal_cofactor(model) * normal;
    out.uv = uv;
    out.material = obj.material_index;
    out.color = color;
    return out;
}

struct SurfaceSample {
    albedo: vec4f,
    metallic: f32,
    perceptual_roughness: f32,
    occlusion: f32,
    // 自发光（线性域）：贴图 rgb × 材质因子；没贴图时就是因子本身
    emissive: vec3f,
}

// 材质参数换算：贴图通道乘标量后 clamp。所有贴图共用记录里的 sampler_index。
//
// 贴图一律走隐式 LOD（mip 滤波）。固定 level 0 时，缩小或掠射的像素会把高频细节
// 欠采样成逐像素抖动：base_color 的 alpha 让远处镂空边缘起噪，MR 的 G 通道让粗糙度
// 逐像素抖、specular 烧成白点（远景街面椒盐噪点即源于此）。
fn sample_surface(mat: MaterialRecord, uv: vec2f) -> SurfaceSample {
    var s: SurfaceSample;
    s.albedo = textureSample(textures[mat.tex_base_color], samplers[mat.sampler_index], uv)
        * mat.base_color;
    var metallic = mat.metallic;
    var perceptual_roughness = mat.perceptual_roughness;
    if (mat.tex_metallic_roughness != NO_TEXTURE) {
        let mr = textureSample(
            textures[mat.tex_metallic_roughness], samplers[mat.sampler_index], uv);
        // glTF 语义：G 通道 = roughness、B 通道 = metallic
        perceptual_roughness = perceptual_roughness * mr.g;
        metallic = metallic * mr.b;
    }
    s.perceptual_roughness = clamp(perceptual_roughness, MIN_PERCEPTUAL_ROUGHNESS, 1.0);
    s.metallic = clamp(metallic, 0.0, 1.0);
    s.occlusion = 1.0;
    if (mat.tex_occlusion != NO_TEXTURE) {
        // glTF 语义：R 通道 = ambient occlusion
        s.occlusion = textureSample(
            textures[mat.tex_occlusion], samplers[mat.sampler_index], uv).r;
    }
    // glTF 语义：emissiveTexture rgb × emissiveFactor；没贴图时因子直接生效
    var emissive = mat.emissive.rgb;
    if (mat.tex_emissive != NO_TEXTURE) {
        emissive = emissive * textureSample(
            textures[mat.tex_emissive], samplers[mat.sampler_index], uv).rgb;
    }
    s.emissive = emissive;
    return s;
}

// 屏幕空间余切框架（Schüler 2015）：入参为一致控制流内预取的位置与 UV 偏导数，供不透明与透明前向共用。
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

// 采样法线贴图并沿余切空间扰动已翻正的几何法线；无法线贴图时直接返回几何法线。
fn perturb_surface_normal(
    mat: MaterialRecord,
    geom_n: vec3f,
    uv: vec2f,
    p_dx: vec3f,
    p_dy: vec3f,
    uv_dx: vec2f,
    uv_dy: vec2f,
) -> vec3f {
    if (mat.tex_normal == NO_TEXTURE) {
        return geom_n;
    }
    let tbn = cotangent_frame(geom_n, p_dx, p_dy, uv_dx, uv_dy);
    let nt = textureSampleGrad(
        textures[mat.tex_normal], samplers[mat.sampler_index], uv, uv_dx, uv_dy,
    ).xy * 2.0 - 1.0;
    let nz = sqrt(max(0.0, 1.0 - dot(nt, nt)));
    return safe_normalize(tbn * vec3f(nt, nz), geom_n);
}
