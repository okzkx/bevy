// 物理天空（单次散射 + 零 LUT 解析多次散射）：沿视线积分大气散射，返回辐亮度
// （线性、pre-exposure 域）。口径照 Unity HDRP Physically Based Sky：三介质
// （瑞利/米氏/臭氧）+ Chapman 解析透射率 + 受光地面（直射 + 天空半球漫射）+
// 空中透视与低海拔地平线平滑过渡带（避免低空几何切线 1px 硬切）。
//
// 不声明绑定：导入方须声明全局 `frame: FrameUniforms`（参数全在帧 UBO）。
// include_sun：可见天空传 true；环境 cubemap 捕获传 false——只排除太阳圆盘，
// 太阳附近的米氏前向散射仍留在捕获里（HDRP 的 cubemap 烘焙同口径）。
// #import core/frame
// #import lighting/brdf

// 主视线积分步数（HDRP 的 SkyView LUT 也用 16 步）。
const SKY_STEPS: u32 = 16u;
// 高空地面射线的空中透视步数（低空近距 < 5 km 走 1 步解析积分，省去无谓步进）
const SKY_GROUND_STEPS_FAR: u32 = 4u;
// 臭氧光学深度的沿线样本数（HDRP 的 2 样本近似）
const SKY_OZONE_SAMPLES: u32 = 2u;

// 某高度处三种介质的系数（全按"纯散射"处理：散射 = 消光；臭氧只吸收）。
struct MediumSample {
    rayleigh: vec3f,
    mie: vec3f,
    ozone: vec3f,
    extinction: vec3f,
}

// 三角臭氧剖面：中心最厚，两侧 width/2 处为 0（与 HDRP 的 OzoneDensity 同形状）。
fn sky_ozone_density(height: f32) -> f32 {
    let center = frame.sky_geo.z;
    let half_width = max(frame.sky_geo.w * 0.5, 1.0);
    return max(0.0, 1.0 - abs(height - center) / half_width);
}

fn sky_sample_medium(height: f32) -> MediumSample {
    let r = frame.sky_rayleigh.rgb * exp(-height / max(frame.sky_rayleigh.w, 1.0));
    let m = vec3f(frame.sky_mie.x * exp(-height / max(frame.sky_mie.y, 1.0)));
    let o = frame.sky_ozone.rgb * sky_ozone_density(height);
    return MediumSample(r, m, o, r + m + o);
}

fn sky_rayleigh_phase(cos_theta: f32) -> f32 {
    return (3.0 / (16.0 * PI)) * (1.0 + cos_theta * cos_theta);
}

// Cornette-Shanks 米氏相函数（正本：render-pipelines.core 的 VolumeRendering.hlsl）。
// g>0 时在 cos_theta=1（正对太阳）出前向峰——这是太阳周围亮区的来源。
fn sky_mie_phase(g: f32, cos_theta: f32) -> f32 {
    let gg = g * g;
    let k = (3.0 / (8.0 * PI)) * (1.0 - gg) / (2.0 + gg);
    let x = max(1.0 + gg - 2.0 * g * cos_theta, 1e-4);
    let inv_sqrt = inverseSqrt(x);
    return k * (1.0 + cos_theta * cos_theta) * (inv_sqrt / x);
}

// 球求交的稳健形式：先除半径再开方，避免两个大数相减损失精度。
// 返回 (近交点, 远交点)；无交返回负值。
fn sky_intersect_sphere(sphere_radius: f32, cos_chi: f32, r: f32) -> vec2f {
    let ratio = sphere_radius / max(r, 1.0);
    let d = ratio * ratio - saturate(1.0 - cos_chi * cos_chi);
    if (d < 0.0) {
        return vec2f(-1.0, -1.0);
    }
    let s = sqrt(d);
    return r * vec2f(-cos_chi - s, -cos_chi + s);
}

// 球求交的稳定形式：k = (r² − S²)/r² 由调用方用**高度差**算成小量，判别式直接
// `c² − k`；上面那个 "ratio² − (1−c²)" 在近切线时是两个近 1 数相减，d 的符号会逐
// 像素抖翻，导致地平线以下出现椒盐噪点。
// 返回 (近交点, 远交点)；无交返回负值。
fn sky_intersect_k(cos_chi: f32, r: f32, k: f32) -> vec2f {
    let d = saturate(cos_chi * cos_chi) - k;
    if (d < 0.0) {
        return vec2f(-1.0, -1.0);
    }
    let s = sqrt(d);
    return r * vec2f(-cos_chi - s, -cos_chi + s);
}

// Chapman 近似（HDRP 同式）：z = r / 标高。
fn sky_chapman_upper(z: f32, cos_theta: f32) -> f32 {
    let c = cos_theta;
    let n = 0.761643 * ((1.0 + 2.0 * z) - (c * c * z));
    let d = c * z + sqrt(z * (1.47721 + 0.273828 * (c * c * z)));
    return 0.5 * c + n / max(d, 1e-6);
}

fn sky_chapman_horizontal(z: f32) -> f32 {
    let r = inverseSqrt(max(z, 1e-6));
    let s = z * r;
    return 0.626657 * (r + 2.0 * s);
}

// 沿射线的臭氧光学深度：把射线裁到臭氧层的两个球壳之间取 2 个样本，
// 乘 0.6 修正（HDRP 的 ComputeOzoneOpticalDepth 同式）。
fn sky_ozone_optical_depth(r: f32, cos_theta: f32, dist_along_ray: f32) -> f32 {
    let planet_r = frame.sky_geo.x;
    let center = frame.sky_geo.z;
    let half = max(frame.sky_geo.w * 0.5, 1.0);
    let t_inner = sky_intersect_sphere(planet_r + max(center - half, 0.0), cos_theta, r);
    let t_outer = sky_intersect_sphere(planet_r + center + half, cos_theta, r);

    var t_entry = 0.0;
    var t_exit = 0.0;
    var t_entry2 = 0.0;
    var t_exit2 = 0.0;
    if (t_inner.x < 0.0 && t_inner.y >= 0.0) {
        // 起点在臭氧层下方：从下层交点入射，到外层出射
        t_entry = t_inner.y;
        t_exit2 = t_outer.y;
        t_entry2 = (t_exit2 + t_entry) * 0.5;
        t_exit = t_entry2;
    } else {
        // 起点在层内或层上：先到下层（打中）或外层出射
        t_entry = max(t_outer.x, 0.0);
        t_exit = select(t_outer.y, t_inner.x, t_inner.x >= 0.0);
        if (t_inner.x >= 0.0 && dist_along_ray > t_inner.y) {
            // 穿过下层再回来，第二段
            t_entry2 = t_inner.y;
            t_exit2 = t_outer.y;
        } else {
            t_exit2 = t_exit;
            t_entry2 = (t_exit2 + t_entry) * 0.5;
            t_exit = t_entry2;
        }
    }
    t_exit = min(t_exit, dist_along_ray);
    t_exit2 = min(t_exit2, dist_along_ray);

    var optical_depth = 0.0;
    let dt = max(t_exit - t_entry, 0.0) * 0.5;
    let dt2 = max(t_exit2 - t_entry2, 0.0) * 0.5;
    for (var i = 0u; i < SKY_OZONE_SAMPLES; i = i + 1u) {
        let f = (f32(i) + 0.5) * 0.5;
        let t = mix(t_entry, t_exit, f);
        let t2 = mix(t_entry2, t_exit2, f);
        // 高度 = sqrt(r² + t(2r·cosθ + t)) − R（余弦定理）
        let h = sqrt(max(r * r + t * (2.0 * r * cos_theta + t), 0.0)) - planet_r;
        let h2 = sqrt(max(r * r + t2 * (2.0 * r * cos_theta + t2), 0.0)) - planet_r;
        optical_depth += sky_ozone_density(h) * dt + sky_ozone_density(h2) * dt2;
    }
    return optical_depth * 0.6;
}

// 到大气顶的光学深度（RGB）：复用调用方已算好的 exp(-height/h_r) 与 exp(-height/h_m)，避免积分步内重复 exp。
fn sky_optical_depth_preexp(r: f32, cos_theta: f32, exp_r: f32, exp_m: f32) -> vec3f {
    let planet_r = frame.sky_geo.x;
    let h_r = max(frame.sky_rayleigh.w, 1.0);
    let h_m = max(frame.sky_mie.y, 1.0);
    let z = vec2f(r / h_r, r / h_m);
    let z0 = vec2f(planet_r / h_r, planet_r / h_m);
    var ch = vec2f(
        sky_chapman_upper(z.x, abs(cos_theta)) * exp_r,
        sky_chapman_upper(z.y, abs(cos_theta)) * exp_m,
    );
    if (cos_theta < 0.0) {
        // 太阳在该点地平线附近/以下：走下半球公式
        let sin_theta = sqrt(saturate(1.0 - cos_theta * cos_theta));
        let zc = z * sin_theta;
        let b = exp(z0 - zc);
        let a = 2.0 * vec2f(sky_chapman_horizontal(zc.x), sky_chapman_horizontal(zc.y));
        ch = a * b - ch;
    }
    let ozone = sky_ozone_optical_depth(r, cos_theta, 1e9);
    return ch.x * h_r * frame.sky_rayleigh.rgb
        + ch.y * h_m * vec3f(frame.sky_mie.x)
        + ozone * frame.sky_ozone.rgb;
}

fn sky_optical_depth(r: f32, cos_theta: f32) -> vec3f {
    let planet_r = frame.sky_geo.x;
    let height = r - planet_r;
    let h_r = max(frame.sky_rayleigh.w, 1.0);
    let h_m = max(frame.sky_mie.y, 1.0);
    return sky_optical_depth_preexp(r, cos_theta, exp(-height / h_r), exp(-height / h_m));
}

struct SkyScatter {
    radiance: vec3f,
    transmittance: vec3f,
}

// 沿射线 [0, t_end] 积分大气散射（单次散射 + 零 LUT 各向同性多次散射近似）。
// steps：天空用 SKY_STEPS(16)；近地地面空中透视用 1 步解析，高空地面用 4 步。
fn sky_integrate_atmosphere(
    planet_r: f32,
    r0: f32,
    dir: vec3f,
    sun_dir: vec3f,
    t_end: f32,
    steps: u32,
    ms_irrad: vec3f,
) -> SkyScatter {
    let up = vec3f(0.0, 1.0, 0.0);
    var radiance = vec3f(0.0);
    var transmittance = vec3f(1.0);
    let cos_phase = dot(dir, sun_dir);
    let p_rayleigh = sky_rayleigh_phase(cos_phase);
    let p_mie = sky_mie_phase(frame.sky_mie.z, cos_phase);
    let inv_4pi = 1.0 / FOUR_PI;
    let inv_steps = 1.0 / f32(steps);
    let inv_hr = 1.0 / max(frame.sky_rayleigh.w, 1.0);
    let inv_hm = 1.0 / max(frame.sky_mie.y, 1.0);
    for (var s = 0u; s < steps; s = s + 1u) {
        // 二次分布采样：近端密、远端疏
        let f0 = f32(s) * inv_steps;
        let f1 = f32(s + 1u) * inv_steps;
        let t0 = f0 * f0 * t_end;
        let t1 = f1 * f1 * t_end;
        let t = (t0 + t1) * 0.5;
        let dt = t1 - t0;

        let p = up * r0 + dir * t;
        let r = max(length(p), planet_r);
        let height = max(r - planet_r, 0.0);
        let n = p / r;
        let exp_r = exp(-height * inv_hr);
        let exp_m = exp(-height * inv_hm);
        let med_r = frame.sky_rayleigh.rgb * exp_r;
        let med_m = vec3f(frame.sky_mie.x * exp_m);
        let med_o = frame.sky_ozone.rgb * sky_ozone_density(height);
        let extinction = med_r + med_m + med_o;
        let seg_t = exp(-extinction * dt);
        let cos_sun = dot(n, sun_dir);
        let t_sun = exp(-sky_optical_depth_preexp(r, cos_sun, exp_r, exp_m));
        let phase = p_rayleigh * med_r + p_mie * med_m;
        // 多次散射近似：各向同性散射，抬亮高光学厚度地平线与背光暗部，暮光平滑收暗
        let ms_vis = smoothstep(-0.18, 0.25, cos_sun);
        let ms_term = ms_irrad * ms_vis * (med_r + med_m) * inv_4pi;
        let source = frame.light_color.rgb * (t_sun * phase + ms_term);
        let sigma = max(extinction, vec3f(1e-12));
        radiance += transmittance * (source - source * seg_t) / sigma;
        transmittance *= seg_t;
    }
    return SkyScatter(radiance, transmittance);
}

fn sky_radiance(dir: vec3f, include_sun: bool) -> vec3f {
    // 常量天空（自检开关）：可见天空与捕获同时变成常量 L，于是 E(n)=πL 是解析
    // 真值。不受 sky_intensity 影响——自检锚点必须是精确的 L；生产路径 w=0 走下面。
    if (frame.sky_uniform.w > 0.5) {
        return frame.sky_uniform.rgb;
    }
    let planet_r = max(frame.sky_geo.x, 1.0);
    let atmos_h = max(frame.sky_geo.y - planet_r, 1.0);
    // 海拔约定：海平面 = 世界 y = 0。地下按 1 m 兜底——r0 与行星半径重合时地面球求交
    // 在近切线处退化，地平线以下会出现逐像素明暗噪点。
    let altitude = max(frame.camera_pos.y, 1.0);
    let r0 = planet_r + altitude;
    let up = vec3f(0.0, 1.0, 0.0);
    let cos_chi = dir.y;

    // k = (r0² − S²)/r0² 全部由高度差算：|k| 量级 1e-7（1 m 海拔）～1e-2，近切线时
    // 不再是两个近 1 数相减
    let k_ground = altitude * (2.0 * planet_r + altitude) / (r0 * r0);
    let k_atmos = (altitude - atmos_h) * (2.0 * planet_r + altitude + atmos_h) / (r0 * r0);
    let t_atmos = sky_intersect_k(cos_chi, r0, k_atmos);
    if (t_atmos.y < 0.0) {
        return vec3f(0.0);
    }
    var t_end = t_atmos.y;
    let t_ground = sky_intersect_k(cos_chi, r0, k_ground);
    var hit_ground = false;
    if (t_ground.x > 1e-3 && t_ground.x < t_end) {
        t_end = t_ground.x;
        hit_ground = true;
    }

    let sun_dir = safe_light_dir(frame.dir_to_light.xyz);
    // 高空参考太阳透射率（每像素仅 1 次 Chapman），驱动多次散射与天空照地近似
    let h_r = max(frame.sky_rayleigh.w, 1.0);
    let cos_ms = clamp(sun_dir.y * 0.5 + 0.5, 0.08, 1.0);
    let t_sun_ms = exp(-sky_optical_depth(planet_r + h_r, cos_ms));
    let ms_irrad = vec3f(0.55, 0.68, 0.86) * t_sun_ms;

    var radiance = vec3f(0.0);
    var transmittance = vec3f(1.0);

    if (hit_ground) {
        // 地平线以下：受光行星地面（太阳直射 + 天空半球漫射）+ 沿线空中透视
        let p = up * r0 + dir * t_end;
        let n = normalize(p);
        let cos_sun = dot(n, sun_dir);
        var direct = vec3f(0.0);
        if (cos_sun > 0.0) {
            let t_sun_g = exp(-sky_optical_depth(planet_r, cos_sun));
            direct = t_sun_g * cos_sun;
        }
        let sky_hemi_vis = smoothstep(-0.18, 0.25, cos_sun);
        let sky_hemi = vec3f(0.14, 0.18, 0.25) * t_sun_ms * sky_hemi_vis;
        let ground_rad = frame.light_color.rgb * (direct + sky_hemi)
            * (frame.sky_ground.rgb / PI);

        // 按海拔统一地面空中透视步数（全帧一致，避免 warp 分歧与步数跳变线）
        let ground_steps = select(1u, SKY_GROUND_STEPS_FAR, altitude > 100.0);
        let atmo_g = sky_integrate_atmosphere(
            planet_r, r0, dir, sun_dir, t_end, ground_steps, ms_irrad,
        );
        radiance = atmo_g.radiance + atmo_g.transmittance * ground_rad;
        transmittance = atmo_g.transmittance;

        // 低海拔地平线平滑过渡带：1 m 海拔时几何切线仅 3.57 km，纯物理空中透视不足以
        // 抹平地平线 1px 硬切。仅在紧贴地平线下方 ~2° 细带内与地平线天空色平滑融合，
        // 并随海拔升高指数收窄（高空完全交回真实长距离物理空中透视）。
        let cos_h = -sqrt(saturate(k_ground));
        let horizon_band = 0.035 * exp(-altitude / 1500.0);
        let delta = cos_h - cos_chi;
        if (horizon_band > 1e-4 && delta < horizon_band) {
            let h_y = min(cos_h + 1e-4, 0.9999);
            let horiz_len = length(dir.xz);
            let h_xz = sqrt(max(1.0 - h_y * h_y, 0.0)) / max(horiz_len, 1e-6);
            let dir_h = select(
                vec3f(1.0, 0.0, 0.0),
                vec3f(dir.x * h_xz, h_y, dir.z * h_xz),
                horiz_len > 1e-6,
            );
            let t_atmos_h = sky_intersect_k(dir_h.y, r0, k_atmos);
            if (t_atmos_h.y > 0.0) {
                let hor = sky_integrate_atmosphere(
                    planet_r, r0, dir_h, sun_dir, t_atmos_h.y, SKY_STEPS, ms_irrad,
                );
                let blend_t = saturate(delta / horizon_band);
                // 弯向地平线侧的 C1 曲线，抵消 HDR→ACES/sRGB 亮部压缩，视觉渐变均匀
                let u = 1.0 - (1.0 - blend_t) * (1.0 - blend_t);
                let w = smoothstep(0.0, 1.0, u);
                radiance = mix(hor.radiance, radiance, w);
            }
        }
    } else {
        let sky = sky_integrate_atmosphere(
            planet_r, r0, dir, sun_dir, t_end, SKY_STEPS, ms_irrad,
        );
        radiance = sky.radiance;
        transmittance = sky.transmittance;
    }

    if (include_sun && !hit_ground) {
        // 太阳圆盘：先用余弦快筛，99.9% 非太阳方向跳过 acos
        let radius = max(frame.sky_sun.y, 1e-4);
        let cos_theta = clamp(dot(dir, sun_dir), -1.0, 1.0);
        if (cos_theta > cos(radius)) {
            let theta = acos(cos_theta);
            let disc = 1.0 - smoothstep(radius * 0.8, radius, theta);
            if (disc > 0.0) {
                radiance += frame.light_color.rgb * max(transmittance, vec3f(0.0))
                    * (frame.sky_sun.x * disc);
            }
        }
    }
    return radiance * frame.sky_intensity;
}
