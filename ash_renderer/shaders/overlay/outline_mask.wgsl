// 选中物体单通道剪影掩码着色器（按需运行，无选中物体时整段跳过零耗时）：
// - 复用现役顶点/索引大池与实例表（first_instance = instance_slot），支持单个实体与父节点整棵子树
//   合画进同一张 R8_UNORM 掩码图，消除子零件内部接缝；
// - 支持 ALPHA_MODE_MASK 镂空裁切（树叶/栏杆仅实心像素写入掩码）与半透明物体（玻璃直接画剪影）；
// - 读取只读主深度图（reverse-Z）区分前景可见（写 1.0）与被前方几何挡住（写 0.5），配管线 MAX 混合，
//   保证物体自身正背面叠画时前景可见态恒压过背面遮挡态，零绘制顺序闪烁。
//
// 接口：
// - set0（BINDLESS_TEXTURE_SET_DESC）：b0 textures / b1 samplers
// - set1（FRAME_UNIFORM_SET_DESC）：b0 frame
// - set2（INSTANCE_SET_DESC）：b0 objects / b1 models / b2 materials
// - set3（GBUFFER_SAMPLED_SET_DESC）：b3 depth_tex
// - push（8B，FRAGMENT）：width / height
enable wgpu_binding_array;
// #import core/mesh

@group(0) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(0) @binding(1) var samplers: binding_array<sampler>;
@group(1) @binding(0) var<uniform> frame: FrameUniforms;
@group(2) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(2) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(2) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(3) @binding(3) var depth_tex: texture_2d<f32>;

struct OutlineMaskPush {
    width: u32,
    height: u32,
}
var<immediate> push: OutlineMaskPush;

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

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let pixel = vec2i(i32(in.clip.x), i32(in.clip.y));
    if (pixel.x < 0 || pixel.y < 0 || pixel.x >= i32(push.width) || pixel.y >= i32(push.height)) {
        discard;
    }
    let mat = materials[in.material];
    // 贴图隐式 LOD 采样必须在非一致分支之前或同材质内执行；仅 MASK 材质按 base_color alpha 裁切。
    let base_alpha = textureSample(
        textures[mat.tex_base_color],
        samplers[mat.sampler_index],
        in.uv,
    ).a * mat.base_color.a * in.color.a;
    if (mat.alpha_mode == ALPHA_MODE_MASK && base_alpha < mat.alpha_cutoff) {
        discard;
    }

    let scene_depth = textureLoad(depth_tex, pixel, 0).r;
    // reverse-Z：深度值越大越近，背景深度为 0。容许相对误差防止同表面略射角自遮挡。
    let eps = max(2.0e-5, scene_depth * 0.006);
    let visible = scene_depth <= 0.0 || (in.clip.z + eps) >= scene_depth;
    let mask_val = select(0.5, 1.0, visible);
    return vec4f(mask_val, 0.0, 0.0, 1.0);
}
