// 延迟光照累积（全屏）：读 G-buffer（albedo/normal/matparam/emissive/depth），逐像素查
// 3D cluster 列表（索引 = 光源常驻表槽号）逐灯累加 BRDF（common/brdf.wgsl），叠加
// 方向光（乘 PCSS 阴影可见性）、环境光与自发光，输出 HDR。
//
// 模式（frame.mode，FRAME_MODE_*）：
// - 0 Shading：BRDF 光照累积（未知值同样走此分支）
// - 1 Unlit / 2 Normal / 3 Position：反照率 / 世界法线 / 深度重建世界位置直出
// - 4..8 调试显示：matparam 单通道灰度直出（metallic/roughness/AO/reflectance）
//   + reverse-Z 深度线性化灰度
// - 9/10 IBL 漫反射/高光贡献直出（IBL 关时黑）
// - 11 GlobalProbe 桶可视化：法线选桶 → 桶中心方向着色（9.3 的映射取证）
//
// 环境项：IBL 开 = 漫反射（SH-L2 或 GlobalProbe 16 桶，按 frame.ibl_mode）+ split-sum
// 高光（**替换**旧常量项，不叠加）；IBL 关 = 步骤 8 原文 `albedo · ambient_color`，
// 逐位一致（回归硬线）。
//
// 背景判定：reverse-Z 深度清 0 = 远平面 → 程序化天空（sky_enabled 关时回清屏色）。
enable wgpu_binding_array;
// #import frame
// #import cluster_lighting
// #import shadow_ubo
// #import fullscreen
// #import sky
// #import ibl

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
// set4 环境光照：b0 预滤波 cube（全 mip）、b1 采样器（cube 与 LUT 共用）、b2 DFG LUT、
// b3 SH-L2 系数（9×vec4，已折叠余弦卷积的 A_l）、b4 GlobalProbe 16 桶（16×4 vec4，
// 已折叠基函数常数；求值式只剩 l0 + l1·n）
@group(4) @binding(0) var env_cube: texture_cube<f32>;
@group(4) @binding(1) var ibl_sampler: sampler;
@group(4) @binding(2) var dfg_lut: texture_2d<f32>;
@group(4) @binding(3) var<storage, read> sh_coeffs: array<vec4f, 9>;
@group(4) @binding(4) var<storage, read> probe_buckets: array<vec4f, 64>;
// 9.7.6 SCGI：全分辨率辐照度（9.7.5 的上采样产物）。按像素 `textureLoad`，不走采样器——
// 上采样已经做完，这里只要"这一像素的那一项"。`a` = 覆盖率（0 = 不接管，回 IBL 基线）。
@group(5) @binding(0) var scgi_irradiance: texture_2d<f32>;
// 10.2 SSAO：全分辨率环境光遮蔽（半分辨率 AO 已经过 2×2 双边上采样）。关档时绑 1×1
// 白图，乘 1.0 是 IEEE 精确恒等，所以这里不判开关、无条件乘——管线布局恒定（R5/R6）。
@group(6) @binding(0) var ssao_ao: texture_2d<f32>;
// 12.4.4 独立全屏阴影遮罩（R8_UNORM）：ScreenShadow Pass 产物；关档绑 1×1 白图乘 1.0 恒等。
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

// CSM 阴影采样在 common/shadow.wgsl（9.6.2 抽取，合成端与 estimation compute 共用）：
// 选级联、法线抬升投影、出盒退级、级间淡出、PCSS 与低档 5 tap PCF 都在那一份里；
// 本入口只声明 shadow UBO 与四张级联图（见下方 set3），调用时把光方向传进去。


// SSAO 采样（10.2）：坐标必须按贴图尺寸钳制——关档绑的是 1×1 白图，
// `textureLoad` 越界读回 0（不是钳边），不钳会把整屏环境项乘成 0 变黑。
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

// 深度反投影：uv → shader-NDC（uv.y = 0.5 - 0.5·ndc.y 的逆变换）→ clip → world
fn world_from_depth(uv: vec2f, depth: f32) -> vec3f {
    let ndc = vec3f(uv.x * 2.0 - 1.0, 1.0 - 2.0 * uv.y, depth);
    let clip = vec4f(ndc, 1.0);
    let world = frame.inv_view_proj * clip;
    return world.xyz / world.w;
}

// —— 环境光照（IBL）：漫反射 SH-L2 辐照度 + 高光 split-sum。IBL 关时两项为 0
// （调用方用 select 回旧常量项，不在这里混合）。
struct IblTerms {
    diffuse: vec3f,
    specular: vec3f,
    irradiance: vec3f,
}

fn ibl_environmental(
    pixel: PixelParams,
    n_in: vec3f,
    v: vec3f,
    perceptual_roughness: f32,
) -> IblTerms {
    var terms: IblTerms;
    if (frame.ibl_enabled == 0u) {
        return terms;
    }
    // 9.2.8：入射法线翻到视向侧（双面几何背面）+ specular AA（法线导数撑开粗糙度）。
    // 两个辅助函数在 common/ibl.wgsl，透明层同口径。
    let n = ibl_normal(n_in, v);
    let no_v = clampNoV(saturate(dot(n, v)));
    let p_ibl = ibl_roughness(n, perceptual_roughness);
    // 漫反射编码二选一（9.3）：0 = SH-L2、1 = GlobalProbe 16 桶。两条都吃同一个
    // 翻转后的法线（9.2.8 口径），否则双面几何上 A/B 比的是两条法线。
    var irradiance = sh_irradiance(n, sh_coeffs);
    if (frame.ibl_mode == 1u) {
        let base = direction_to_bucket_index(n, 4u) * 4u;
        irradiance = probe16_eval(
            n,
            probe_buckets[base].xyz,
            probe_buckets[base + 1u].xyz,
            probe_buckets[base + 2u].xyz,
            probe_buckets[base + 3u].xyz);
    }
    // E(n) 已含余弦卷积与基函数常数，Lambert BRDF 只再乘 1/π
    let phys_irradiance = irradiance * frame.ibl_intensity;
    terms.irradiance = phys_irradiance;
    terms.diffuse = pixel.diffuseColor * Fd_Lambert() * phys_irradiance;
    // 坑：粗糙度必须用 perceptualRoughness（matparam.b），pixel.roughness 是 α = p²，
    // 直接喂 mip 会把粗糙面算得过锐。
    // 10.3：抽成 `ibl_specular_from`（common/ibl.wgsl）与 SSR 合成 pass 共用，式子逐字节不变。
    terms.specular = ibl_specular_from(
        env_cube, ibl_sampler, dfg_lut, n, v, no_v, p_ibl, pixel.f0, frame.ibl_intensity);
    return terms;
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
        // 深度切片可视化：空白区深灰底，有效深度按 reverse-Z 映射至 0.08..0.95 便于分辨高低层次
        let vis = select(0.02, 0.08 + 0.87 * d * d, d > 0.0);
        return vec4f(vec3f(vis), 1.0);
    }
    let albedo = textureSampleLevel(albedo_tex, gbuf_sampler, in.uv, 0.0);
    let depth = textureSampleLevel(depth_tex, gbuf_sampler, in.uv, 0.0);
    // 背景：reverse-Z 清 0 = 远平面，无几何写深度
    if (depth.r <= 1e-6) {
        if (frame.mode == MODE_SHADING && shadow_dbg == 2u) {
            return vec4f(vec3f(1.0), 1.0);
        }
        // 天空只在 Shading 画：调试视图（mode 1..8）保持清屏色，免得仪器视图被污染。
        // 关天空时原样回清屏色（不乘曝光、不做等价变形），与无天空基线逐位一致。
        if (frame.sky_enabled == 0u || frame.mode != MODE_SHADING) {
            return vec4f(CLEAR_COLOR, 1.0);
        }
        // 方向 = 近平面点 − 相机位置（透视下就是该像素的射线方向）。坑：不能用
        // ndc.z=0（远平面）反投影——reverse-Z + 无限远投影下那是 w=0 的无穷远点，
        // 归一化出 NaN，天空会退化成全屏地平线色。ndc.z=1 是近平面，反投影有限。
        let v = world_from_depth(in.uv, 1.0) - frame.camera_pos.xyz;
        let dir = select(vec3f(0.0, 1.0, 0.0), normalize(v), dot(v, v) > 1e-12);
        // 天空与直接光同在 pre-exposure 域：这里乘曝光，天空函数内部不乘
        return vec4f(sky_radiance(dir, true) * EXPOSURE, 1.0);
    }
    if frame.mode == MODE_UNLIT {
        return vec4f(albedo.rgb, 1.0);
    }
    let n = normalize(textureSampleLevel(normal_tex, gbuf_sampler, in.uv, 0.0).xyz);
    if frame.mode == MODE_NORMAL {
        return vec4f(n * 0.5 + vec3f(0.5), 1.0);
    }
    if frame.mode == MODE_POSITION {
        return vec4f(world_from_depth(in.uv, depth.r) * 0.0625 + vec3f(0.5), 1.0);
    }
    // —— 调试显示：matparam 单通道灰度直出（8bit 量化后的原值）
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
    if frame.mode == MODE_SSAO {
        // 10.2 调试视图：屏幕空间 AO 灰度直出（含双边上采样）；关档是白 dummy，整屏白。
        return vec4f(vec3f(ssao_at(vec2i(i32(in.clip.x), i32(in.clip.y)))), 1.0);
    }
    if frame.mode == MODE_DEPTH {
        // reverse-Z 深度线性化。坑：片段阶段 @builtin(position).w = 1/clip.w，不能直接
        // 当视深——先反投影重建世界位置，再经 view_proj 取 clip.w（透视下即正的视深），
        // 除以 far 归一（far 取 cluster 参数，同帧同相机）。
        let world = world_from_depth(in.uv, depth.r);
        let view_depth = (frame.view_proj * vec4f(world, 1.0)).w;
        let t = saturate(view_depth / max(cluster_params.far, 1e-4));
        return vec4f(vec3f(t), 1.0);
    }

    // —— Shading（mode 0 及未知值）：BRDF 光照累积
    // matparam：r = metallic / g = AO / b = perceptualRoughness / a = reflectance 原值
    let matparam = textureSampleLevel(matparam_tex, gbuf_sampler, in.uv, 0.0);
    let world_pos = world_from_depth(in.uv, depth.r);
    let V = normalize(frame.camera_pos.xyz - world_pos);
    let NoV = clampNoV(saturate(dot(n, V)));
    let pixel = getStandardPixelParams(albedo.rgb, matparam.r, matparam.b, matparam.a);
    // AO 乘在直接光贡献上
    let occlusion = matparam.g;

    // 点光源先累加、方向光后加（累加顺序即浮点结果，保持不变）
    var light_sum = accumulate_cluster_lights(
        vec3f(0.0), cluster_params, in.clip.xy, pixel, world_pos, V, n, NoV, occlusion);

    // —— 方向光（帧 UBO 里的单光，不进灯表）：NoL × 颜色强度，无衰减
    let l = safe_light_dir(frame.dir_to_light.xyz);
    let dir_NoL = saturate(dot(n, l));
    let px_coord = vec2i(i32(in.clip.x), i32(in.clip.y));
    let shadow_vis = shadow_mask_at(px_coord);
    if (shadow_dbg == 2u) {
        return vec4f(vec3f(shadow_vis), 1.0);
    }
    if (shadow_dbg == 1u) {
        let tint = shadow_cascade_debug_color(world_pos);
        let shaded = tint * (0.28 + 0.72 * shadow_vis * max(dir_NoL, 0.15));
        return vec4f(shaded, 1.0);
    }
    if (dir_NoL > 0.0) {
        // 直读独立 ScreenShadow 产出的 R8_UNORM 遮罩（关档绑 1×1 白图恒 1.0）
        light_sum = light_sum + surfaceShading(
            pixel, l, vec4f(frame.light_color.rgb, 1.0), 1.0, dir_NoL, V, n, NoV, occlusion)
            * shadow_vis;
    }

    // 环境项：IBL 开 = 漫反射 + 高光（替换旧常量项）；关 = 步骤 8 原文 albedo × ambient。
    // 两条调试档（9/10）直出 IBL 单项贡献，用来读方向性与能量。
    let ibl = ibl_environmental(pixel, n, V, matparam.b);
    if frame.mode == MODE_IBL_DIFFUSE {
        return vec4f(ibl.diffuse * EXPOSURE, 1.0);
    }
    if frame.mode == MODE_IBL_SPECULAR {
        return vec4f(ibl.specular * EXPOSURE, 1.0);
    }
    if frame.mode == MODE_PROBE_BUCKETS {
        // 桶可视化（9.3）：法线选桶 → 桶中心方向 RGB 编码，用来肉眼核对映射/接缝
        let center = bucket_index_to_direction(direction_to_bucket_index(n, 4u), 4u);
        return vec4f(center * 0.5 + vec3f(0.5), 1.0);
    }
    // 10.2 SSAO：AO 只乘环境项（IBL 漫反射 + 常量 ambient），不乘直射阴影与高光——
    // 直射一侧已有 `matparam.g` 材质 AO（R1），两条语义分开、互不漂移。
    // 坐标必须按贴图尺寸钳制：关档绑的是 1×1 白图，`textureLoad` 越界读回 0（不是钳边），
    // 会让整屏环境项乘 0 变黑。正常全分辨率 AO 上钳制是恒等，不引入额外分支。
    let ao = ssao_at(vec2i(i32(in.clip.x), i32(in.clip.y)));
    // SCGI 融合：以世界空间表面缓存替换 Volume 内漫反射，同时利用 SCGI/IBL 辐照度比值推导
    // 低频环境可见度，结合粗糙度与视线夹角做 Lagarde 间接高光遮蔽（消除背阴墙面/室内泛灰塑料反光）。
    // `frame.scgi.x == 0` 或 `a == 0` 时逐像素平滑回退至纯 IBL 基线（关态逐位一致）。
    var scgi_diffuse = ibl.diffuse * ao;
    var scgi_specular = ibl.specular;
    if (frame.scgi.x != 0u && frame.ibl_enabled != 0u) {
        let irr = textureLoad(
            scgi_irradiance,
            vec2i(i32(in.clip.x), i32(in.clip.y)),
            0,
        );
        let cov = clamp(irr.a, 0.0, 1.0);
        let gi_intensity = max(bitcast<f32>(frame.scgi.y), 0.0);
        let so_strength = clamp(bitcast<f32>(frame.scgi.z), 0.0, 1.0);
        // SCGI 已自带体素级大中尺度遮挡，此处仅补轻度微表面接触遮蔽（0.35 权重），
        // 避免与已有遮挡叠乘造成室内暗角发闷压死；完全开阔处 occlusion=ao=1 严格保持 1.0。
        let micro_ao = mix(1.0, min(occlusion, ao), 0.35);
        let irr_raw = irr.rgb * 100.0;
        let replacement = pixel.diffuseColor * Fd_Lambert() * (irr_raw * gi_intensity) * micro_ao;
        scgi_diffuse = mix(ibl.diffuse * ao, replacement, cov);

        if (so_strength > 0.0 && cov > 0.0) {
            let scgi_luma = dot(irr_raw, vec3f(0.2126, 0.7152, 0.0722));
            let ibl_luma = max(dot(ibl.irradiance, vec3f(0.2126, 0.7152, 0.0722)), 1e-3);
            let gi_vis = clamp(scgi_luma / ibl_luma, 0.0, 1.0);
            let ao_macro = max(sqrt(gi_vis), 0.16);
            let ao_eff = min(ao_macro, mix(1.0, min(occlusion, ao), 0.6));
            let p_rough = clamp(matparam.b, 0.04, 1.0);
            let spec_occ_raw = clamp(
                pow(NoV + ao_eff, exp2(-16.0 * p_rough - 1.0)) - 1.0 + ao_eff,
                0.0,
                1.0,
            );
            let spec_occ = mix(1.0, max(spec_occ_raw, 0.14), cov * so_strength);
            scgi_specular = ibl.specular * spec_occ;
        }
    }
    let ambient = albedo.rgb * frame.ambient_color.rgb * ao;
    let environment = select(
        ambient,
        scgi_diffuse + scgi_specular,
        frame.ibl_enabled != 0u,
    );
    // 自发光：不受光照/阴影/AO 影响，直接加进 HDR。Bevy StandardMaterial 默认
    // emissive_exposure_weight = 0，即自发光不随相机曝光缩放；本引擎的 EXPOSURE
    // 锚在 20000 lx 直射（0.00016），跟着乘会把 glTF 的 emissiveFactor=1 压到
    // 不可见。加在曝光乘算之外，结果同样写进 HDR、跟着进 Bloom。
    let emissive = textureSampleLevel(emissive_tex, gbuf_sampler, in.uv, 0.0).rgb;
    return vec4f((light_sum + environment) * EXPOSURE + emissive, 1.0);
}
