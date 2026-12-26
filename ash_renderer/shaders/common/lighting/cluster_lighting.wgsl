// cluster 点光源累加（不透明光照累积与透明前向共用）。导入方须声明全局
// `frame`（FrameUniforms）、`lights: array<LightRecord>` 与
// `clusters: array<ClusterRecord>`。
// #import core/frame
// #import lighting/brdf
// #import lighting/cluster

// 在 acc 上逐灯累加本片元所在 cluster 的点光源贡献（加法顺序 = 调用方既有的
// 累加顺序）。NoL ≤ 0 或衰减 ≤ 0 的灯不累加。
// 空槽（半径 ≤ 0）cluster_build 已不入列表，这里再判一次只为防御。
// pixel_xy = 片元像素坐标（@builtin(position).xy）；视深由 world_pos 现算。
fn accumulate_cluster_lights(acc: vec3f, p: ClusterParams, pixel_xy: vec2f, pixel: PixelParams, world_pos: vec3f, V: vec3f, n: vec3f, NoV: f32, occlusion: f32) -> vec3f {
    var light_sum = acc;
    if (p.light_count > 0u) {
        let view_depth = (frame.view_proj * vec4f(world_pos, 1.0)).w;
        let record = clusters[cluster_index(p, pixel_xy, view_depth)];
        for (var k = 0u; k < record.count; k = k + 1u) {
            let light = lights[record.indices[k]];
            let radius = light.pos_radius.w;
            if (radius <= 0.0) {
                continue;
            }
            let posToLight = light.pos_radius.xyz - world_pos;
            let dist2 = dot(posToLight, posToLight);
            let r2 = radius * radius;
            if (dist2 >= r2) {
                continue;
            }
            let inv_dist = inverseSqrt(max(dist2, 1e-12));
            let l = posToLight * inv_dist;
            let NoL = dot(n, l);
            if (NoL <= 0.0) {
                continue;
            }
            let falloff = 1.0 / max(r2, 1e-8);
            let attenuation = (getSquareFalloffAttenuation(dist2, falloff) / max(dist2, 1e-4))
                * light_spot_attenuation(light, -l);
            if (attenuation > 0.0) {
                light_sum = light_sum + surfaceShading(
                    pixel, l, light.color_intensity, attenuation, NoL, V, n, NoV, occlusion);
            }
        }
    }
    return light_sum;
}
