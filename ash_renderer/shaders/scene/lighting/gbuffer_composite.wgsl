// 延迟光照累积（全屏）：读 G-buffer（albedo/normal/matparam/emissive/depth），逐像素查
// 3D cluster 列表（索引 = 光源常驻表槽号）逐灯累加 BRDF（`common/lighting/brdf.wgsl`），叠加
// 方向光（乘屏幕阴影遮罩）、环境光（IBL / SCGI / SSAO）与自发光，输出 HDR。
//
// 模式（frame.mode，FRAME_MODE_*）：
// - 0 Shading：BRDF 光照累积（未知值同样走此分支）
// - 1 Unlit / 2 Normal / 3 Position：反照率 / 世界法线 / 深度重建世界位置直出
// - 4..8 调试显示：matparam 单通道灰度直出（metallic/roughness/AO/reflectance）
//   + reverse-Z 深度线性化灰度
// - 9/10 IBL 漫反射/高光贡献直出（IBL 关时黑；提前早退跳过直接光与阴影循环）
// - 11 GlobalProbe 桶可视化：法线选桶 → 桶中心方向着色（提前早退）
// - 12 SSAO 灰度直出
//
// 背景判定：reverse-Z 深度清 0 = 远平面 → 程序化天空（sky_enabled 关时回清屏色）。
// #import core/color_space
// #import core/frame
// #import core/fullscreen
// #import core/octahedral
// #import lighting/cluster_lighting
// #import lighting/shadow_ubo
// #import lighting/sky
// #import lighting/ibl

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var albedo_tex: texture_2d<f32>;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(1) @binding(4) var gbuf_sampler: sampler;
@group(1) @binding(5) var matparam_tex: texture_2d<f32>;
@group(1) @binding(6) var emissive_tex: texture_2d<f32>;
@group(2) @binding(0) var<storage, read> cluster_params: ClusterParams;
@group(2) @binding(1) var<storage, read> lights: array<LightRecord>;
@group(2) @binding(2) var<storage, read> clusters: array<ClusterRecord>;
// set3 阴影：b0 阴影 UBO（级联矩阵/分割带/调试参数）+ b1 5 层深度数组（仅 MapSlice 调试视图读取）。
@group(3) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(3) @binding(1) var shadow_map_array: texture_depth_2d_array;
// set4 环境光照：b0 预滤波 cube、b1 采样器、b2 DFG LUT、b3 SH-L2 系数、b4 GlobalProbe 16 桶。
@group(4) @binding(0) var env_cube: texture_cube<f32>;
@group(4) @binding(1) var ibl_sampler: sampler;
@group(4) @binding(2) var dfg_lut: texture_2d<f32>;
@group(4) @binding(3) var<storage, read> sh_coeffs: array<vec4f, 9>;
@group(4) @binding(4) var<storage, read> probe_buckets: array<vec4f, 64>;
// set5 SCGI：b0 全分辨率上采样辐照度（a = 覆盖率），b2 全分辨率逐像素纯几何天空开放度。
@group(5) @binding(0) var scgi_irradiance: texture_2d<f32>;
@group(5) @binding(2) var scgi_sky_open: texture_2d<f32>;
// set6 SSAO：全分辨率环境光遮蔽（关档绑 1×1 白图，乘 1.0 恒等）。
@group(6) @binding(0) var ssao_ao: texture_2d<f32>;
// set7 独立全屏阴影遮罩（R8_UNORM，关档绑 1×1 白图恒 1.0）。
@group(7) @binding(0) var shadow_mask: texture_2d<f32>;

const MODE_SHADING: u32 = 0u;   // 宿主侧名为 FRAME_MODE_LAMBERT
const MODE_UNLIT: u32 = 1u;
const MODE_NORMAL: u32 = 2u;
const MODE_POSITION: u32 = 3u;
const MODE_METALLIC: u32 = 4u;
const MODE_ROUGHNESS: u32 = 5u;
const MODE_AO: u32 = 6u;
const MODE_REFLECTANCE: u32 = 7u;
const MODE_DEPTH: u32 = 8u;
const MODE_IBL_DIFFUSE: u32 = 9u;
const MODE_IBL_SPECULAR: u32 = 10u;
const MODE_PROBE_BUCKETS: u32 = 11u;
const MODE_SSAO: u32 = 12u;

// 清屏色（线性域），须与宿主侧 CLEAR_COLOR 同值
const CLEAR_COLOR: vec3f = vec3f(0.02, 0.06, 0.14);

// SSAO 采样：坐标必须按贴图尺寸钳制（关档绑 1×1 白图，越界 textureLoad 会返 0）。
fn ssao_at(pixel: vec2i) -> f32 {
    let size = vec2i(vec2u(textureDimensions(ssao_ao)));
    let coord = clamp(pixel, vec2i(0), size - vec2i(1));
    return textureLoad(ssao_ao, coord, 0).r;
}

// 独立屏幕阴影遮罩读取（关档绑 1×1 白图，钳制坐标恒返 1.0）。
fn shadow_mask_at(pixel: vec2i) -> f32 {
    let size = vec2i(vec2u(textureDimensions(shadow_mask)));
    let coord = clamp(pixel, vec2i(0), size - vec2i(1));
    return textureLoad(shadow_mask, coord, 0).r;
}

// 阴影级联着色调试可视化（绿/青/橙/红四级 + 末级远距淡出灰化）。
fn shadow_cascade_debug_color(world_pos: vec3f) -> vec3f {
    let view_depth = dot(world_pos - shadow.camera_pos.xyz, shadow.camera_forward.xyz);
    let palette = array<vec3f, 4>(
        vec3f(0.18, 0.85, 0.30),
        vec3f(0.18, 0.72, 0.92),
        vec3f(0.95, 0.65, 0.15),
        vec3f(0.92, 0.22, 0.25),
    );
    for (var c = 0u; c < 4u; c = c + 1u) {
        if (view_depth <= shadow.splits[c]) {
            var col = palette[c];
            if (c == 3u) {
                let far = max(shadow.map_size.w, shadow.splits[3]);
                let fade = smoothstep(far * 0.88, far, view_depth);
                col = mix(col, vec3f(0.45), fade);
            }
            return col;
        }
    }
    return vec3f(0.35, 0.35, 0.38);
}

// 环境光照（IBL）：复用调用方已计算的翻正面法线、NoV 与 specular AA 粗糙度，保证与高光遮蔽同口径。
fn ibl_environmental(
    pixel: PixelParams,
    n_ibl: vec3f,
    v: vec3f,
    no_v_ibl: f32,
    p_ibl: f32,
) -> IblTerms {
    var terms: IblTerms;
    if (frame.ibl_enabled == 0u) {
        return terms;
    }
    var irradiance = sh_irradiance(n_ibl, sh_coeffs);
    if (frame.ibl_mode == 1u) {
        let base = direction_to_bucket_index(n_ibl, 4u) * 4u;
        irradiance = probe16_eval(
            n_ibl,
            probe_buckets[base].xyz,
            probe_buckets[base + 1u].xyz,
            probe_buckets[base + 2u].xyz,
            probe_buckets[base + 3u].xyz);
    }
    return ibl_compose_terms(
        pixel.diffuseColor,
        pixel.f0,
        n_ibl,
        v,
        no_v_ibl,
        p_ibl,
        irradiance,
        frame.ibl_intensity,
        env_cube,
        ibl_sampler,
        dfg_lut,
    );
}

struct ScgiEnv {
    color: vec3f,
    spec_occ: f32,
}

// SCGI 融合：以世界空间表面缓存替换 Volume 内漫反射（乘 1 - f_env 保持光滑介质掠射能量守恒），
// 并结合逐像素纯几何天空开放度与 Lagarde 局部高光遮蔽抑制背阴/室内泛灰；
// 关闭天空 IBL（`frame.ibl_enabled == 0`）但开启 SCGI 时，仍按覆盖率 `cov` 用 SCGI 替换常量 `ambient`。
fn apply_scgi(
    pixel: PixelParams,
    ibl: IblTerms,
    ambient: vec3f,
    px_coord: vec2i,
    no_v_ibl: f32,
    p_ibl: f32,
    occlusion: f32,
    ao: f32,
) -> ScgiEnv {
    let ibl_on = frame.ibl_enabled != 0u;
    // 无 IBL 但开启 SCGI 时同样从 DFG LUT 计算 f_env，与开 IBL 室内保持一致的 (1 - f_env) 漫反射能量守恒与室内高光基底。
    var f_env = ibl.f_env;
    if (!ibl_on && frame.scgi.x != 0u) {
        let ab = ibl_dfg(dfg_lut, ibl_sampler, no_v_ibl, p_ibl);
        f_env = pixel.f0 * ab.x + vec3f(ab.y);
    }
    let k_d_env = max(vec3f(1.0) - f_env, vec3f(0.0));
    var scgi_diffuse = select(ambient, ibl.diffuse * k_d_env * ao * occlusion, ibl_on);
    var scgi_specular = select(vec3f(0.0), ibl.specular, ibl_on);
    var spec_occ = 1.0;
    if (frame.scgi.x != 0u) {
        let irr = textureLoad(scgi_irradiance, px_coord, 0);
        let cov = clamp(irr.a, 0.0, 1.0);
        let gi_intensity = max(bitcast<f32>(frame.scgi.y), 0.0);
        // 烘焙材质 AO 100% 保留体素解析不到的微腔体，屏幕 SSAO 以高权重压实墙根与家具接触影。
        let micro_ao = occlusion * mix(1.0, ao, 0.90);
        let irr_raw = irr.rgb * GI_INV_PRE_EXPOSURE;
        let replacement = pixel.diffuseColor * k_d_env * Fd_Lambert() * (irr_raw * gi_intensity) * micro_ao;
        let so_strength = clamp(bitcast<f32>(frame.scgi.z), 0.0, 1.0);
        if (!ibl_on) {
            scgi_diffuse = mix(ambient, replacement, cov);
            if (cov > 0.0) {
                let local_spec_occ = ibl_local_specular_occlusion(no_v_ibl, p_ibl, occlusion, ao);
                let eff_local = mix(1.0, local_spec_occ, cov * so_strength);
                scgi_specular = scgi_indoor_specular(irr_raw, gi_intensity, f_env, cov * eff_local);
            }
            return ScgiEnv(scgi_diffuse + scgi_specular, 0.0);
        }
        // 未覆盖退回项按相机级天空开放度兜底，避免封闭室内极少数空洞倒灌晴空漫反射/高光。
        let cam_sky_gate = clamp(bitcast<f32>(frame.scgi.w), 0.0, 1.0);
        let fallback_diffuse = ibl.diffuse * k_d_env * ao * occlusion * cam_sky_gate;
        scgi_diffuse = mix(fallback_diffuse, replacement, cov);

        if (so_strength > 0.0) {
            let sky_base = mix(1.0, cam_sky_gate, so_strength);
            if (cov > 0.0) {
                // 逐像素纯几何半球天空开放度直驱宏观高光门控：密闭室内（<=0.01）严封为 0 杜绝晴空倒灌，
                // 站在拱廊下望向中庭及室外背阴竖直玻璃幕墙按真实可见天空比例保留清晰天光反射。
                let pixel_sky_open = clamp(textureLoad(scgi_sky_open, px_coord, 0).r, 0.0, 1.0);
                let sky_macro = smoothstep(0.01, 0.15, pixel_sky_open) * sqrt(pixel_sky_open);
                // 局部微表面与屏幕空间高光遮蔽（Lagarde）：与 reflection_composite 统一使用 (no_v_ibl, p_ibl)。
                let local_spec_occ = ibl_local_specular_occlusion(no_v_ibl, p_ibl, occlusion, ao);
                let sky_mix = mix(sky_base, mix(1.0, sky_macro, so_strength), cov);
                let eff_local = mix(1.0, local_spec_occ, cov * so_strength);
                spec_occ = sky_mix * eff_local;
                // 在室外天空高光被压低的补权区间用本地 SCGI 辐照度构建低频室内高光基底；乘 cov 保证 cov → 0+ C0 连续。
                let indoor_weight = cov * max(eff_local - spec_occ, 0.0);
                let indoor_spec = scgi_indoor_specular(irr_raw, gi_intensity, f_env, indoor_weight);
                scgi_specular = ibl.specular * spec_occ + indoor_spec;
            } else {
                spec_occ = sky_base;
                scgi_specular = ibl.specular * spec_occ;
            }
        }
    }
    return ScgiEnv(scgi_diffuse + scgi_specular, spec_occ);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let shadow_dbg = u32(shadow.debug_params.x + 0.5);
    if (frame.mode == MODE_SHADING && shadow_dbg == 3u) {
        let slice = min(u32(shadow.debug_params.y + 0.5), 3u);
        let c0_layer = i32(shadow.map_size.z + 0.5);
        let layer = select(i32(slice + 1u), c0_layer, slice == 0u);
        let msize = vec2<i32>(vec2u(textureDimensions(shadow_map_array)));
        let mpx = clamp(vec2<i32>(in.uv * vec2f(msize)), vec2<i32>(0), msize - vec2<i32>(1));
        let d = textureLoad(shadow_map_array, mpx, layer, 0);
        let vis = select(0.02, 0.08 + 0.87 * d * d, d > 0.0);
        return vec4f(vec3f(vis), 1.0);
    }

    let depth = textureSampleLevel(depth_tex, gbuf_sampler, in.uv, 0.0);
    // 背景：reverse-Z 清 0 = 远平面，无几何写深度（提前返回，省掉天空像素的 albedo 贴图读取）
    if (depth.r <= 1e-6) {
        if (frame.mode == MODE_SHADING && shadow_dbg == 2u) {
            return vec4f(vec3f(1.0), 1.0);
        }
        if (frame.sky_enabled == 0u || frame.mode != MODE_SHADING) {
            return vec4f(CLEAR_COLOR, 1.0);
        }
        // 用近平面（ndc.z=1）反投影计算射线方向，避免无限远投影下 ndc.z=0 产生 w=0 退化。
        let v = world_from_depth(in.uv, 1.0, frame.inv_view_proj) - frame.camera_pos.xyz;
        let dir = safe_normalize(v, vec3f(0.0, 1.0, 0.0));
        return vec4f(sky_radiance(dir, true) * EXPOSURE, 1.0);
    }
    let albedo = textureSampleLevel(albedo_tex, gbuf_sampler, in.uv, 0.0);
    if frame.mode == MODE_UNLIT {
        return vec4f(albedo.rgb, 1.0);
    }

    let n = safe_normalize(
        textureSampleLevel(normal_tex, gbuf_sampler, in.uv, 0.0).xyz,
        vec3f(0.0, 1.0, 0.0),
    );
    if frame.mode == MODE_NORMAL {
        return vec4f(n * 0.5 + vec3f(0.5), 1.0);
    }
    if frame.mode == MODE_PROBE_BUCKETS {
        // 桶可视化提前早退：仅依赖法线，不进入直接光/阴影/IBL 循环。
        let center = bucket_index_to_direction(direction_to_bucket_index(n, 4u), 4u);
        return vec4f(center * 0.5 + vec3f(0.5), 1.0);
    }
    if frame.mode == MODE_POSITION {
        return vec4f(world_from_depth(in.uv, depth.r, frame.inv_view_proj) * 0.0625 + vec3f(0.5), 1.0);
    }
    if (frame.mode == MODE_METALLIC || frame.mode == MODE_ROUGHNESS
        || frame.mode == MODE_AO || frame.mode == MODE_REFLECTANCE) {
        let m = textureSampleLevel(matparam_tex, gbuf_sampler, in.uv, 0.0);
        let c = select(
            select(
                select(m.r, m.g, frame.mode == MODE_AO),
                m.b, frame.mode == MODE_ROUGHNESS),
            m.a, frame.mode == MODE_REFLECTANCE);
        return vec4f(vec3f(c), 1.0);
    }
    let px_coord = vec2i(i32(in.clip.x), i32(in.clip.y));
    if frame.mode == MODE_SSAO {
        return vec4f(vec3f(ssao_at(px_coord)), 1.0);
    }
    if frame.mode == MODE_DEPTH {
        let world = world_from_depth(in.uv, depth.r, frame.inv_view_proj);
        let view_depth = (frame.view_proj * vec4f(world, 1.0)).w;
        let t = saturate(view_depth / max(cluster_params.far, 1e-4));
        return vec4f(vec3f(t), 1.0);
    }

    // 阴影调试视图提前早退：跳过 IBL 与 cluster 点光循环
    if (frame.mode == MODE_SHADING && shadow_dbg == 2u) {
        return vec4f(vec3f(shadow_mask_at(px_coord)), 1.0);
    }
    if (frame.mode == MODE_SHADING && shadow_dbg == 1u) {
        let world_dbg = world_from_depth(in.uv, depth.r, frame.inv_view_proj);
        let l_dbg = safe_light_dir(frame.dir_to_light.xyz);
        let shadow_vis_dbg = shadow_mask_at(px_coord);
        let tint = shadow_cascade_debug_color(world_dbg);
        let shaded = tint * (0.28 + 0.72 * shadow_vis_dbg * max(saturate(dot(n, l_dbg)), 0.15));
        return vec4f(shaded, 1.0);
    }

    // —— 材质与几何重建（IBL 调试早退与正常 Shading 共用）
    let matparam = textureSampleLevel(matparam_tex, gbuf_sampler, in.uv, 0.0);
    let world_pos = world_from_depth(in.uv, depth.r, frame.inv_view_proj);
    let V = safe_normalize(frame.camera_pos.xyz - world_pos, vec3f(0.0, 0.0, 1.0));
    let NoV = clampNoV(saturate(dot(n, V)));
    let n_ibl = ibl_normal(n, V);
    let no_v_ibl = clampNoV(saturate(dot(n_ibl, V)));
    let p_ibl = ibl_roughness(n_ibl, matparam.b);
    let pixel = getStandardPixelParams(albedo.rgb, matparam.r, matparam.b, matparam.a);
    let occlusion = matparam.g;

    // 环境项评估与 IBL 调试早退前置：MODE_IBL_* 跳过昂贵的 cluster 点光循环、方向光 BRDF 与阴影采样。
    let ibl = ibl_environmental(pixel, n_ibl, V, no_v_ibl, p_ibl);
    if frame.mode == MODE_IBL_DIFFUSE {
        return vec4f(ibl.diffuse * EXPOSURE, 1.0);
    }
    if frame.mode == MODE_IBL_SPECULAR {
        return vec4f(ibl.specular * EXPOSURE, 1.0);
    }

    // —— Shading（mode 0 及未知值）：无影点/聚光柔和乘入屏幕 SSAO 压实接触缝（材质 occlusion 已在 surfaceShading 乘过一次）
    let ao = ssao_at(px_coord);
    let direct_ao = mix(1.0, ao, clamp(frame.direct_ao_strength, 0.0, 1.0));
    var light_sum = accumulate_cluster_lights(
        vec3f(0.0), cluster_params, in.clip.xy, pixel, world_pos, V, n, NoV, occlusion)
        * direct_ao;

    let l = safe_light_dir(frame.dir_to_light.xyz);
    let dir_NoL = saturate(dot(n, l));
    let shadow_vis = shadow_mask_at(px_coord);
    if (dir_NoL > 0.0) {
        light_sum = light_sum + surfaceShading(
            pixel, l, vec4f(frame.light_color.rgb, 1.0), 1.0, dir_NoL, V, n, NoV, occlusion)
            * shadow_vis;
    }

    // 常量环境光与 IBL 漫反射均同时乘入 SSAO 与材质 AO；关闭 IBL 时若开启 SCGI 仍保留人工光多跳漫反射。
    let ambient = albedo.rgb * frame.ambient_color.rgb * ao * occlusion;
    let scgi_env = apply_scgi(pixel, ibl, ambient, px_coord, no_v_ibl, p_ibl, occlusion, ao);
    let environment = scgi_env.color;
    let spec_occ = scgi_env.spec_occ;
    // 自发光不随相机曝光缩放，直接叠加进 HDR 供后续 Bloom 消费；
    // alpha 透传本像素实际施加到 IBL 高光的 spec_occ，供 SSR 反射合成按同口径扣减防负值死黑。
    let emissive = textureSampleLevel(emissive_tex, gbuf_sampler, in.uv, 0.0).rgb;
    return vec4f((light_sum + environment) * EXPOSURE + emissive, spec_occ);
}
