// 透明前向绘制（vertex + fragment 双入口）：Clustered Forward 透明层。
// 顶点段与 gbuffer_write 共用 `common/core/mesh.wgsl`（set2 常驻表按 instance_index
// 读，firstInstance 携带槽号）；fragment 做透明行的光照与 alpha 输出——与不透明
// 光照累积用同样的光源、同一份 BRDF（`common/lighting/brdf.wgsl`）和 cluster 点光源列表
//（3D cluster 索引 = 屏幕 tile × 深度片）。
//
// blend 形态（管线端 SRC_ALPHA/ONE_MINUS_SRC_ALPHA）：输出直色（非预乘），
// alpha = 贴图 a × 材质 base_color.a。深度 = 不透明 G-buffer 深度附件重绑（loadOp
// LOAD、只测不写——被不透明覆盖的透明片元被 depth test 剔除）。
//
// 接口：set0/set1/set2 与 G-buffer 写入管线相同；set3 = 光源分簇集
//（b0 ClusterParams / b1 lights / b2 cluster 列表）；set4 = IBL 集（透明层接 IBL 基线，
// 不接不透明专用 SCGI）。
enable wgpu_binding_array;
// #import core/mesh
// #import core/octahedral
// #import lighting/cluster_lighting
// #import lighting/ibl
// #import lighting/shadow_ubo
// #import lighting/shadow

@group(0) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(0) @binding(1) var samplers: binding_array<sampler>;
@group(1) @binding(0) var<uniform> frame: FrameUniforms;
@group(2) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(2) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(2) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(3) @binding(0) var<storage, read> params: ClusterParams;
@group(3) @binding(1) var<storage, read> lights: array<LightRecord>;
@group(3) @binding(2) var<storage, read> clusters: array<ClusterRecord>;
// set4 环境光照：b0 预滤波 cube、b1 采样器、b2 DFG LUT、b3 SH-L2 系数、
// b4 GlobalProbe 16 桶（与不透明合成同源）。
@group(4) @binding(0) var env_cube: texture_cube<f32>;
@group(4) @binding(1) var ibl_sampler: sampler;
@group(4) @binding(2) var dfg_lut: texture_2d<f32>;
@group(4) @binding(3) var<storage, read> sh_coeffs: array<vec4f, 9>;
@group(4) @binding(4) var<storage, read> probe_buckets: array<vec4f, 64>;
// set5 阴影：透明物体轻量 4-tap 硬件 PCF 接影（遵循同一开关与远距淡出）
@group(5) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(5) @binding(1) var shadow_map_array: texture_depth_2d_array;
@group(5) @binding(2) var shadow_cmp_sampler: sampler_comparison;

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
fn fs_main(in: VsOut, @builtin(front_facing) is_front: bool) -> @location(0) vec4f {
    // 屏幕空间偏导数在一致控制流内预取，供法线贴图切空间扰动与 IBL 粗糙度抗锯齿复用。
    let p_dx = dpdx(in.world_pos);
    let p_dy = dpdy(in.world_pos);
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);

    let mat = materials[in.material];
    let surf = sample_surface(mat, in.uv);
    let albedo = surf.albedo * in.color;

    // 背面与负缩放镜像网格统一翻正几何法线，再叠加法线贴图扰动，与不透明 G-buffer 口径一致。
    var geom_n = safe_normalize(in.world_normal, vec3f(0.0, 1.0, 0.0));
    if (!is_front) {
        geom_n = -geom_n;
    }
    let n = perturb_surface_normal(mat, geom_n, in.uv, p_dx, p_dy, uv_dx, uv_dy);
    let V = safe_normalize(frame.camera_pos.xyz - in.world_pos, vec3f(0.0, 0.0, 1.0));
    let n_ibl = ibl_normal(n, V);
    let p_ibl = ibl_roughness(n_ibl, surf.perceptual_roughness);

    // 调试显示模式与不透明合成保持一致口径（SSAO 仅作用于不透明 G-buffer，透明层跳过）。
    if (frame.mode != 0u) {
        switch frame.mode {
            case 1u: { return vec4f(albedo.rgb, albedo.a); }
            case 2u: { return vec4f(n * 0.5 + vec3f(0.5), albedo.a); }
            case 3u: { return vec4f(in.world_pos * 0.0625 + vec3f(0.5), albedo.a); }
            case 4u: { return vec4f(vec3f(surf.metallic), albedo.a); }
            case 5u: { return vec4f(vec3f(surf.perceptual_roughness), albedo.a); }
            case 6u: { return vec4f(vec3f(surf.occlusion), albedo.a); }
            case 7u: { return vec4f(vec3f(mat.reflectance), albedo.a); }
            case 8u: {
                let view_depth = (frame.view_proj * vec4f(in.world_pos, 1.0)).w;
                let t = saturate(view_depth / max(params.far, 1e-4));
                return vec4f(vec3f(t), albedo.a);
            }
            case 11u: {
                let center = bucket_index_to_direction(direction_to_bucket_index(n, 4u), 4u);
                return vec4f(center * 0.5 + vec3f(0.5), albedo.a);
            }
            case 12u: { discard; }
            default: {}
        }
    }

    let pixel = getStandardPixelParams(albedo.rgb, surf.metallic, surf.perceptual_roughness, mat.reflectance);
    let NoV = clampNoV(saturate(dot(n, V)));

    // 环境项评估：IBL 与常量环境光统一乘入材质 AO 贴图（surf.occlusion）。
    var ibl_diffuse = vec3f(0.0);
    var ibl_specular = vec3f(0.0);
    var environment = albedo.rgb * frame.ambient_color.rgb * surf.occlusion;
    if (frame.ibl_enabled != 0u) {
        let no_v = clampNoV(saturate(dot(n_ibl, V)));
        var e: vec3f;
        if (frame.ibl_mode == 1u) {
            let base = direction_to_bucket_index(n_ibl, 4u) * 4u;
            e = probe16_eval(
                n_ibl,
                probe_buckets[base].xyz,
                probe_buckets[base + 1u].xyz,
                probe_buckets[base + 2u].xyz,
                probe_buckets[base + 3u].xyz);
        } else {
            e = sh_irradiance(n_ibl, sh_coeffs);
        }
        let ibl = ibl_compose_terms(
            pixel.diffuseColor,
            pixel.f0,
            n_ibl,
            V,
            no_v,
            p_ibl,
            e,
            frame.ibl_intensity,
            env_cube,
            ibl_sampler,
            dfg_lut,
        );
        ibl_diffuse = ibl.diffuse * surf.occlusion;
        ibl_specular = ibl.specular;
        environment = ibl_diffuse + ibl_specular;
    }
    if (frame.mode == 9u) {
        return vec4f(ibl_diffuse * EXPOSURE, albedo.a);
    }
    if (frame.mode == 10u) {
        return vec4f(ibl_specular * EXPOSURE, albedo.a);
    }

    // 方向光先加、点光源后累加（保持浮点累加顺序稳定）。
    var light_sum = vec3f(0.0);
    let l = safe_light_dir(frame.dir_to_light.xyz);
    let dir_NoL = saturate(dot(n, l));
    if (dir_NoL > 0.0) {
        let sh = shadow_visibility_fast(in.world_pos, n, l, in.clip.xy);
        light_sum = light_sum + surfaceShading(
            pixel, l, vec4f(frame.light_color.rgb, 1.0), 1.0, dir_NoL, V, n, NoV, surf.occlusion)
            * sh;
    }
    light_sum = accumulate_cluster_lights(
        light_sum, params, in.clip.xy, pixel, in.world_pos, V, n, NoV, surf.occlusion);

    return vec4f((light_sum + environment) * EXPOSURE + surf.emissive, albedo.a);
}
