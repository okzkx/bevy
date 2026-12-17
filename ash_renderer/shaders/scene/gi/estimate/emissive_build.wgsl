// 自发光三角形表并行展开（compute，vkCmdDispatchIndirect 驱动，每工作组 64 条三角形并行）：
// 1. 仅在场景/材质/变换脏帧由 `emissive_plan` 驱动执行，静态移动零耗时；
// 2. 按三角形并行展开世界坐标与面积，采样自发光贴图并预剔除零面积与全黑三角形；
// 3. 辐射亮度按 `1 / EXPOSURE` 对齐主合成 pass 物理曝光域，带安全上限防止 FP16 溢出；
// 4. workgroup 共享内存聚合一次全局 `atomicAdd(&dispatch_args[12], valid)` 写入持久表。
enable wgpu_binding_array;
// #import lighting/brdf
// #import gi/cell
// #import gi/emissive
// #import core/instance

// 宿主 VERTEX_STRIDE = 36B（位置 3 + 法线 3 + UV 2 + 顶点色 1 = 9×f32）。
const RAY_VERTEX_STRIDE_F32: u32 = 9u;

@group(0) @binding(12) var<storage, read_write> emissive_triangles: array<EmissiveTriangle>;
@group(0) @binding(16) var<storage, read> emissive_chunks: array<vec4u>;
@group(0) @binding(19) var<storage, read_write> dispatch_args: array<atomic<u32>, 16>;
@group(1) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(1) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(1) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(2) @binding(1) var<storage, read> vertices: array<f32>;
@group(2) @binding(2) var<storage, read> indices: array<u32>;
@group(3) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(3) @binding(1) var samplers: binding_array<sampler>;

// 物理域对齐系数：gbuffer_composite 将自发光加在 `* EXPOSURE` 之外，物理辐射亮度等价 `emissive / EXPOSURE`。
const EMISSIVE_TO_PHYSICAL: f32 = 1.0 / EXPOSURE;
// 预曝光域落地前的单条辐亮度安全上限，防止极亮自发光在 RGBA16F 阶段溢出 Inf。
const EMISSIVE_MAX_RADIANCE: f32 = 30000.0;
const EMISSIVE_MIN_AREA: f32 = 1e-6;
const EMISSIVE_MIN_LUMA: f32 = 1e-4;

var<workgroup> wg_valid: atomic<u32>;
var<workgroup> wg_culled: atomic<u32>;
var<workgroup> wg_base: u32;

@compute @workgroup_size(64)
fn cs_main(
    @builtin(workgroup_id) wid: vec3u,
    @builtin(local_invocation_id) lid: vec3u,
) {
    if (lid.x == 0u) {
        atomicStore(&wg_valid, 0u);
        atomicStore(&wg_culled, 0u);
        wg_base = 0u;
    }
    workgroupBarrier();

    var has_record = false;
    var local_idx = 0u;
    var record: EmissiveTriangle;

    if (wid.x < GI_EMISSIVE_CHUNK_CAPACITY) {
        let chunk = emissive_chunks[wid.x];
        let object_slot = chunk.x;
        let tri_idx = chunk.y + lid.x;
        let tri_count = chunk.z;
        if (tri_idx < tri_count) {
            let object = objects[object_slot];
            let model = models[object_slot];
            let material = materials[object.material_index];

            let base = object.first_index + tri_idx * 3u;
            let o0 = (indices[base] + object.vertex_base) * RAY_VERTEX_STRIDE_F32;
            let o1 = (indices[base + 1u] + object.vertex_base) * RAY_VERTEX_STRIDE_F32;
            let o2 = (indices[base + 2u] + object.vertex_base) * RAY_VERTEX_STRIDE_F32;
            let p0 = (model * vec4f(vec3f(vertices[o0], vertices[o0 + 1u], vertices[o0 + 2u]), 1.0)).xyz;
            let p1 = (model * vec4f(vec3f(vertices[o1], vertices[o1 + 1u], vertices[o1 + 2u]), 1.0)).xyz;
            let p2 = (model * vec4f(vec3f(vertices[o2], vertices[o2 + 1u], vertices[o2 + 2u]), 1.0)).xyz;
            let e1 = p1 - p0;
            let e2 = p2 - p0;
            let area = 0.5 * length(cross(e1, e2));

            if (area > EMISSIVE_MIN_AREA) {
                var radiance = material.emissive.rgb;
                if (material.tex_emissive != NO_TEXTURE) {
                    let uv0 = vec2f(vertices[o0 + 6u], vertices[o0 + 7u]);
                    let uv1 = vec2f(vertices[o1 + 6u], vertices[o1 + 7u]);
                    let uv2 = vec2f(vertices[o2 + 6u], vertices[o2 + 7u]);
                    let tex_idx = material.tex_emissive;
                    let smp_idx = material.sampler_index;
                    // 按三角形 UV 纹素面积派生适配 mip，并采重心 + 三顶点内缩共 4 点均值，
                    // 避免带局部亮条/图案的大面片单点重心踩黑而误剔除或失真。
                    let tex_dims = vec2f(textureDimensions(textures[tex_idx], 0));
                    let duv1 = (uv1 - uv0) * tex_dims;
                    let duv2 = (uv2 - uv0) * tex_dims;
                    let texel_area = 0.5 * abs(duv1.x * duv2.y - duv1.y * duv2.x);
                    let max_mip = f32(max(textureNumLevels(textures[tex_idx]), 1u) - 1u);
                    let mip = clamp(0.5 * log2(max(texel_area * 0.25, 1.0)), 0.0, max_mip);
                    let uv_c = (uv0 + uv1 + uv2) * (1.0 / 3.0);
                    let s0 = textureSampleLevel(textures[tex_idx], samplers[smp_idx], uv_c, mip).rgb;
                    let s1 = textureSampleLevel(
                        textures[tex_idx],
                        samplers[smp_idx],
                        mix(uv_c, uv0, 0.5),
                        mip,
                    ).rgb;
                    let s2 = textureSampleLevel(
                        textures[tex_idx],
                        samplers[smp_idx],
                        mix(uv_c, uv1, 0.5),
                        mip,
                    ).rgb;
                    let s3 = textureSampleLevel(
                        textures[tex_idx],
                        samplers[smp_idx],
                        mix(uv_c, uv2, 0.5),
                        mip,
                    ).rgb;
                    radiance = radiance * ((s0 + s1 + s2 + s3) * 0.25);
                }
                let clean = max(radiance, vec3f(0.0));
                let peak = max(clean.r, max(clean.g, clean.b));
                if (peak > EMISSIVE_MIN_LUMA) {
                    let physical = min(clean * EMISSIVE_TO_PHYSICAL, vec3f(EMISSIVE_MAX_RADIANCE));
                    let flux = emissive_triangle_flux(area, physical);
                    record.p0 = vec4f(p0, area);
                    record.e1 = vec4f(e1, 0.0);
                    record.e2 = vec4f(e2, 0.0);
                    record.emissive = vec4f(physical, flux);
                    has_record = true;
                    local_idx = atomicAdd(&wg_valid, 1u);
                } else {
                    atomicAdd(&wg_culled, 1u);
                }
            } else {
                atomicAdd(&wg_culled, 1u);
            }
        }
    }
    workgroupBarrier();

    if (lid.x == 0u) {
        let v = atomicLoad(&wg_valid);
        if (v > 0u) {
            wg_base = atomicAdd(&dispatch_args[12], v);
        }
        let c = atomicLoad(&wg_culled);
        if (c > 0u) {
            atomicAdd(&dispatch_args[14], c);
        }
    }
    workgroupBarrier();

    if (has_record) {
        let dst = wg_base + local_idx;
        if (dst < GI_EMISSIVE_CAPACITY) {
            emissive_triangles[dst] = record;
        } else {
            atomicAdd(&dispatch_args[13], 1u);
        }
    }
}
