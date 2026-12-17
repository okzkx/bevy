// CSM shadow depth pass 写入（真正无 FS 的纯顶点深度管线）：
// 把 cascade 光空间矩阵乘到世界位置直出，走硬件纯深度光栅化最高吞吐通道；
// 深度与主链同向 reverse-Z（清 0 + GREATER，近=1/远=0），硬件 depthClamp + depthBias 由管线启用。
// #import lighting/shadow_ubo

@group(0) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(1) @binding(0) var<uniform> shadow: ShadowUniforms;

var<immediate> push: PushShadow;
struct PushShadow {
    cascade: u32,
}

@vertex
fn vs_main(
    @location(0) position: vec3f,
    @builtin(instance_index) instance_index: u32,
) -> @builtin(position) vec4f {
    let world = models[instance_index] * vec4f(position, 1.0);
    return shadow.cascade_view_proj[push.cascade] * world;
}
