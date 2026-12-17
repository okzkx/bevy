// CSM shadow depth pass MASK 镂空写入：
// 使用硬件自动导数 mip 采样（轻负 mip bias 保叶缘轮廓同时消除 mip-0 高频闪烁），
// 覆盖多级联（Medium/High 为 c0+c1，Ultra 为 c0..c2），彻底闭环 F29。
enable wgpu_binding_array;
// #import core/instance
// #import lighting/shadow_ubo

@group(0) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(0) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(0) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(1) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(2) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(2) @binding(1) var samplers: binding_array<sampler>;

var<immediate> push: PushShadow;
struct PushShadow {
    cascade: u32,
}

struct ShadowOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) material: u32,
}

@vertex
fn vs_main(
    @location(0) position: vec3f,
    @location(2) uv: vec2f,
    @builtin(instance_index) instance_index: u32,
) -> ShadowOut {
    let world = models[instance_index] * vec4f(position, 1.0);
    var out: ShadowOut;
    out.clip = shadow.cascade_view_proj[push.cascade] * world;
    out.uv = uv;
    out.material = objects[instance_index].material_index;
    return out;
}

@fragment
fn fs_main(in: ShadowOut) {
    let mat = materials[in.material];
    // 必须在一致控制流内做隐式导数采样：本管线仅承接 MASK 图元，-0.5 mip bias 兼顾锐利与抗闪烁。
    let alpha = textureSampleBias(
        textures[mat.tex_base_color],
        samplers[mat.sampler_index],
        in.uv,
        -0.5,
    ).a * mat.base_color.a;
    if (mat.alpha_mode == ALPHA_MODE_MASK && alpha < mat.alpha_cutoff) {
        discard;
    }
}
