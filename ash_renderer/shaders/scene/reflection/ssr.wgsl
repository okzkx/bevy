// 屏幕空间反射步进（10.3，半分辨率 compute）。
//
// 口径（与施工计划 §1 一致）：
// - **世界空间步进**：`P(t) = origin + dir·t`，每步用 `frame.view_proj` 投影回屏幕取 uv 与
//   视深（`clip.w`，与 SSAO/调试图 MODE_DEPTH 同口径），不引入视图矩阵（UBO 无 view 矩阵，
//   352B 契约不动）。
// - 命中判定：相邻两次有效采样的 NDC z 差由正转负（射线点先落在表面之前、后落到表面
//   之后，说明线段在这两步之间穿过几何），命中后 4 次二分细化。深度差直接用采样点的
//   `clip.z / clip.w` 与深度图比较，两者同源同量纲（reverse-Z 下越近越大），不经
//   `clip_w` 这类「对 clip 点求视距」的换算。轮廓边缘的深度是跳变的（球面直接跳到
//   地面），「差值落在容差内」的旧判据会把从物体旁边擦过的射线也判成命中，表现为物体
//   外圈一圈假反射；变号本身就能把这类跳变排除掉。
// - 天空（reverse-Z 深度 <= 1e-6）与屏幕外的步直接跳过；起点沿法线抬 2 cm 防自相交。
// - 输出半分辨率 RGBA16F：rgb = 命中色（从 HDR 拷贝里取，已含曝光），a = 权重 w：
//   `w = gate_roughness · gate_distance · edge_fade · intensity`，clamp 到 0..1。
//   w = 0 表示「这次不接管」，合成 pass 靠它做加 0 的 IEEE 恒等。
// - 粗糙度门控：`perceptualRoughness > roughness_cutoff` 的像素直接写 0，反射交给 IBL。
// - 时域：本帧结果与「上一帧同奇偶历史」按本像素看见的表面点重投影后混合（质量加权），
//   抖动用 Halton(2,3) 在本像素内偏移。历史视距存两通道：r = 表面点视距（相机/遮挡），
//   g = 命中面视距（场景物体是否移动），两者同时通过才接纳历史。
//   不做 Hi-Z（线性步进）。

// #import frame
// #import ibl
// #import sky

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var albedo_tex: texture_2d<f32>;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(2) var hdr_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(1) @binding(4) var gbuf_sampler: sampler;
@group(1) @binding(5) var matparam_tex: texture_2d<f32>;
@group(2) @binding(0) var reflection: texture_storage_2d<rgba16float, write>;
@group(2) @binding(1) var hist_color_tex: texture_2d<f32>;
@group(2) @binding(2) var hist_depth_tex: texture_2d<f32>;
@group(2) @binding(3) var hist_color_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(4) var hist_depth_out: texture_storage_2d<rg32float, write>;

// push（128 B）布局与 `ssr_pass.rs::SSR_PUSH_BYTES` / `reflection.rs::reflection_push` 一一对应：
// 0..24 尺寸与步数、24..44 五个 f32 参数、48..112 上一帧 view_proj、112..120 抖动、
// 120..124 时域权重（0 = 关闭）。
struct PushSsr {
    full_w: u32,
    full_h: u32,
    half_w: u32,
    half_h: u32,
    steps: u32,
    _pad0: u32,
    max_t: f32,
    thickness: f32,
    roughness_cutoff: f32,
    edge_fade: f32,
    intensity: f32,
    _pad1: u32,
    prev_view_proj: mat4x4f,
    jitter: vec2f,
    temporal_weight: f32,
    _pad2: f32,
}

var<immediate> push: PushSsr;

// 深度反投影：uv → shader-NDC → clip → world（与 gbuffer_composite / ssao 同式）。
fn world_from_depth(uv: vec2f, depth: f32) -> vec3f {
    let ndc = vec3f(uv.x * 2.0 - 1.0, 1.0 - 2.0 * uv.y, depth);
    let clip = vec4f(ndc, 1.0);
    let world = frame.inv_view_proj * clip;
    return world.xyz / world.w;
}

// 视深：透视下 clip.w 就是沿视线方向的正距离（取投影矩阵第 4 行点积）。
fn clip_w(clip: vec4f) -> f32 {
    let row = vec4f(
        frame.view_proj[0].w,
        frame.view_proj[1].w,
        frame.view_proj[2].w,
        frame.view_proj[3].w,
    );
    return dot(row, clip);
}

// 世界点 → 屏幕 uv；返回 false 表示在相机背后或屏幕外。
fn project_uv(p: vec3f) -> vec2f {
    let clip = frame.view_proj * vec4f(p, 1.0);
    let ndc = clip.xy / clip.w;
    return vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
}

fn inside(uv: vec2f) -> bool {
    return uv.x >= 0.0 && uv.x < 1.0 && uv.y >= 0.0 && uv.y < 1.0;
}

// 步进结果：命中色、权重、命中表面的世界点（时域重投影要用）、是否命中。
struct SsrHit {
    color: vec3f,
    weight: f32,
    /// 命中表面的视距（`clip.w`，米）：历史图存的就是它，下一帧按视距近似判遮挡/去鬼影。
    surface_w: f32,
    hit: u32,
}

fn none_hit() -> SsrHit {
    return SsrHit(vec3f(0.0), 0.0, 0.0, 0u);
}

// 对单个半分辨率采样做一次步进，返回本帧结果（不含时域）。
fn trace_ssr(uv: vec2f, pix: vec2i, phase: f32) -> SsrHit {
    let full = vec2f(f32(max(push.full_w, 1u)), f32(max(push.full_h, 1u)));
    let depth = textureLoad(depth_tex, pix, 0).r;
    // 天空：没有可反射的东西，写 0（合成 pass 加 0 恒等）
    if (depth <= 1e-6) {
        return none_hit();
    }
    let matparam = textureLoad(matparam_tex, pix, 0);
    let perceptual_roughness = matparam.b;
    // 粗糙度门控：模糊面交给 IBL，屏幕空间反射只服务镜面
    if (perceptual_roughness > push.roughness_cutoff) {
        return none_hit();
    }
    let world = world_from_depth(uv, depth);
    let v = normalize(frame.camera_pos.xyz - world);
    let n_raw = normalize(textureLoad(normal_tex, pix, 0).xyz);
    // 法线翻到视向侧（双面几何），与合成端 `ibl_environmental` 同口径
    let n = ibl_normal(n_raw, v);
    let dir = reflect(-v, n);
    let origin = world + n * 0.02;
    let t_min = 0.25;
    let steps = max(push.steps, 1u);
    // 对数步进：近处步密（薄物体/近场反射不发虚），远处步疏（一根 16 m 的射线不必每 25 cm 采一次）。
    // 均匀步进在同样的步数下要么漏薄物体、要么把 max_t 吃掉。
    let max_t = max(push.max_t, t_min * 1.01);
    let ratio = exp(log(max_t / t_min) / f32(steps));

    var prev_t = t_min;
    // 上一次有效采样的深度差（在 NDC z 上比较，见下）。哨兵取「在几何后面」，让第一次
    // 采样不可能单独构成变号：必须先见到 delta > 0（射线点在表面之前）才谈得上穿过。
    // 取反哨兵会让「第一步就落在几何后面」的像素（掠射、轮廓内侧）在 i=0 直接判命中，
    // 表现为物体边上的一圈假反射外壳。
    var prev_delta = -1.0;
    // 上一个「明确在几何之前」的采样点（delta < 0）。命中细化必须从这对前后夹逼开始，
    // 否则 bracket 落在几何内部，二分收敛到错误的交点，表现为掠射处一圈圈台阶带。
    var front_t = t_min;
    var has_front = false;
    var hit_t = t_min;
    var hit_uv = uv;
    var found = false;
    var i = 0u;
    loop {
        if (i >= steps) {
            break;
        }
        // 步内抖动：把整条对数采样串在 t 上平移 ±半步。命中的判定是「离散采样由前转后」，
        // 采样相位固定时，同一个像素的判定逐年不变（梳齿状死边）；相位每帧抖开，时域累积
        // 才能把边界平均成连续过渡。
        let t = t_min * pow(ratio, f32(i + 1u) + phase);
        let p = origin + dir * t;
        let clip = frame.view_proj * vec4f(p, 1.0);
        if (clip.w <= 0.0) {
            break;
        }
        let suv = project_uv(p);
        if (inside(suv)) {
            let spix = vec2i(clamp(suv * full, vec2f(0.0), full - vec2f(1.0)));
            let sd = textureLoad(depth_tex, spix, 0).r;
            if (sd > 1e-6) {
                // 深度差在 NDC z 上算：采样点的 NDC z 与深度图同源同量纲（reverse-Z 下
                // 越近越大），不依赖 clip_w 对 clip 点是否还是「视距」这一假设。
                let delta = clip.z / clip.w - sd;
                // 命中三条件：①射线点落到该像素场景之后 ②上一步采样还在表面之前（由
                // 「前」转「后」，线段确实在两步之间穿过表面）③命中面朝向来向（掠射同
                // 一平面时法线与射线同向，dot >= 0，直接排除自反射假命中）。
                let hit_n = normalize(textureLoad(normal_tex, spix, 0).xyz);
                if (delta < 0.0 && prev_delta > 0.0 && dot(hit_n, dir) < -0.05) {
                    hit_t = t;
                    hit_uv = suv;
                    found = true;
                    break;
                }
                if (delta > 0.0) {
                    front_t = t;
                    has_front = true;
                }
                prev_delta = delta;
            }
        }
        prev_t = t;
        i = i + 1u;
    }
    if (!found) {
        // 天空回退：没命中屏幕几何的射线按方向直接求物理天空辐亮度（与背景天空同一个函数、
        // 同一曝光域），而不是回屏幕里找天空像素。后者在俯视机位会把太阳亮斑的镜像采成
        // 一块块硬边白斑，而且覆盖区被 inside() 切出锯齿边。天穹在场景几何之外，屏幕空间
        // 步进永远打不中它，这里必须由方向解析给出。
        if (frame.sky_enabled == 0u) {
            return none_hit();
        }
        let sky = sky_radiance(dir, true) * EXPOSURE;
        let gate_r = saturate(1.0 - perceptual_roughness / max(push.roughness_cutoff, 1e-3));
        return SsrHit(sky, clamp(gate_r * push.intensity, 0.0, 1.0), max_t, 1u);
    }

    // 二分细化：t0 在几何前面、t1 在后面，4 次把命中点收敛到像素级。
    // t0 取「最后一个 delta < 0 的采样点」而不是上一个采样点——掠射时上一个采样点往往
    // 已经在几何内部，那样二分区间不含真实交点。
    var t0 = select(max(prev_t, t_min), front_t, has_front);
    var t1 = hit_t;
    for (var k = 0u; k < 4u; k = k + 1u) {
        let tm = 0.5 * (t0 + t1);
        let p = origin + dir * tm;
        let clip = frame.view_proj * vec4f(p, 1.0);
        if (clip.w <= 0.0) {
            break;
        }
        let suv = project_uv(p);
        if (!inside(suv)) {
            break;
        }
        let spix = vec2i(clamp(suv * full, vec2f(0.0), full - vec2f(1.0)));
        let sd = textureLoad(depth_tex, spix, 0).r;
        if (sd <= 1e-6) {
            t0 = tm;
            continue;
        }
        if (clip.z / clip.w > sd) {
            t0 = tm;
        } else {
            t1 = tm;
        }
    }

    let final_uv = project_uv(origin + dir * t1);
    if (!inside(final_uv)) {
        return none_hit();
    }
    // 复核（世界尺度）：把射线收敛点与命中像素重建出的表面点比距离。真交点两者相距
    // 只剩 bracket/16 的量级；轮廓处的深度跳变（球面直接跳到地面）与掠射假命中里，
    // 两点相距等于物体的厚度或掠射偏置，用 thickness（米）就能干净地拒掉。
    let hit_point = origin + dir * (0.5 * (t0 + t1));
    let hpix = vec2i(clamp(final_uv * full, vec2f(0.0), full - vec2f(1.0)));
    let hdepth = textureLoad(depth_tex, hpix, 0).r;
    if (hdepth <= 1e-6) {
        return none_hit();
    }
    let surface_point = world_from_depth(final_uv, hdepth);
    if (distance(surface_point, hit_point) > max(push.thickness, 1e-3)) {
        return none_hit();
    }
    let color = textureSampleLevel(hdr_tex, gbuf_sampler, final_uv, 0.0).rgb;
    // 权重三项：粗糙度、距离、屏幕边缘（边缘的命中会被裁掉，不可信）
    let gate_roughness = saturate(1.0 - perceptual_roughness / max(push.roughness_cutoff, 1e-3));
    // 距离只在接近射程末端时淡出：原来的 `1 - t/max_t` 线性衰减会把 12 m 处的掠射反射
    // 压到 50%，镜面反射被平白涂灰；能量上的衰减只应来自 GGX 的粗糙度项，不该按走路
    // 距离打折。这里只保留「快出射程」的收尾，其余一律满权重。
    let gate_distance = 1.0 - smoothstep(push.max_t * 0.6, push.max_t, t1);
    let border = min(min(final_uv.x, 1.0 - final_uv.x), min(final_uv.y, 1.0 - final_uv.y));
    let edge = saturate(border / max(push.edge_fade, 1e-4));
    let w = clamp(gate_roughness * gate_distance * edge * push.intensity, 0.0, 1.0);
    return SsrHit(color, w, clip_w(vec4f(surface_point, 1.0)), 1u);
}

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let half = vec2u(max(push.half_w, 1u), max(push.half_h, 1u));
    if (gid.x >= half.x || gid.y >= half.y) {
        return;
    }
    let full = vec2f(f32(max(push.full_w, 1u)), f32(max(push.full_h, 1u)));
    let half_f = vec2f(half);
    // 抖动：在本像素内偏移采样中心（半分辨率像素单位），时域累积把二值命中的抖动平均掉。
    let uv = (vec2f(gid.xy) + vec2f(0.5) + push.jitter) / half_f;
    let pix = vec2i(clamp(uv * full, vec2f(0.0), full - vec2f(1.0)));
    let depth = textureLoad(depth_tex, pix, 0).r;

    // 时域锚点必须**不含抖动**：抖动会把「本像素看见的地板点」沿视线推出去几米（掠射角下
    // 一像素就是好几米），用抖动后的点算视距，前后两帧对不上，历史每帧都被判无效 ——
    // 表现为时域完全不起作用、边界维持硬梳齿。这里用像素中心重算一份稳定的锚点。
    let uv_c = (vec2f(gid.xy) + vec2f(0.5)) / half_f;
    let pix_c = vec2i(clamp(uv_c * full, vec2f(0.0), full - vec2f(1.0)));
    let depth_c = textureLoad(depth_tex, pix_c, 0).r;
    var surf_c = vec3f(0.0);
    var prim_w = 0.0;
    if (depth_c > 1e-6) {
        surf_c = world_from_depth(uv_c, depth_c);
        prim_w = clip_w(vec4f(surf_c, 1.0));
    }

    // 历史钥匙（命中面视距）必须**与抖动相位无关**：抖动在 t 与 uv 上都会改变离散步进
    // 落在哪个面上，若直接用抖动后的命中做钥匙，静止画面也会隔帧判失效，表现为整帧翻面
    // （实测约 5 万像素级、相位交替）。这里用像素中心 + 零相位单独步进一次，钥匙逐帧位
    // 逐位相同；它只在时域开启时才需要。
    var key_hit_w = 0.0;
    if (push.temporal_weight > 0.0 && depth_c > 1e-6) {
        key_hit_w = trace_ssr(uv_c, pix_c, 0.0).surface_w;
    }

    var color = vec3f(0.0);
    var w = 0.0;
    if (depth > 1e-6) {
        let res = trace_ssr(uv, pix, push.jitter.x);
        color = res.color;
        w = res.weight;
    }

    // 时域累积（质量加权平均，不是逐帧 mix）：
    //   m  = tw*m_历史 + (1-tw)*w_本帧        —— 有效样本质量，天然等于「该 texel 的命中率」
    //   c  = (tw*m_历史*c_历史 + (1-tw)*w_本帧*c_本帧) / m
    // 用逐帧 mix 时，未命中的帧会把颜色按 (1-tw) 拉向 0，边界 texel 永远在 0 与有色之间跳；
    // 质量加权平均则在命中稀疏处把 m 收敛成小数，边界由 m 平滑过渡，不再出现梳齿。
    // 锚点是「本像素看见的表面点」（屏幕位置对齐），历史里存该表面点的视距做有效性判据。
    if (push.temporal_weight > 0.0 && prim_w > 0.0) {
        let pc = push.prev_view_proj * vec4f(surf_c, 1.0);
        if (pc.w > 1e-4) {
            let puv = vec2f(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5);
            if (inside(puv)) {
                let hs = vec2f(textureDimensions(hist_color_tex));
                let hp = vec2i(clamp(puv * hs, vec2f(0.0), hs - vec2f(1.0)));
                // 历史视距两通道：r = 本像素看见的表面点（地板）视距，g = 命中反射面视距。
                // 前者挡相机/遮挡变化，后者挡**场景物体移动**——相机不动、球被搬走时
                // 地板点视距不变，但命中面从球面换成远处地面，g 校验失败即失效。
                let hd = textureLoad(hist_depth_tex, hp, 0);
                if (hd.x > 0.0 && abs(hd.x - prim_w) <= max(0.02, prim_w * 0.01)) {
                    let hc = textureLoad(hist_color_tex, hp, 0);
                    // 命中面一致性：静止时同一反射点视距逐帧不变；物体一动，差值是米级。
                    // near..far 之间软衰减，far 之外硬失效，静止画面不受影响。
                    let d_hit = abs(hd.y - key_hit_w);
                    let near = max(0.25, key_hit_w * 0.03);
                    let far = max(1.0, key_hit_w * 0.15);
                    var sim = 1.0 - smoothstep(near, far, d_hit);
                    if (key_hit_w <= 0.0 && hd.y > 0.0) {
                        // 本帧该像素已不落在任何反射物体上，历史命中作废。
                        sim = 0.0;
                    }
                    let tw = clamp(push.temporal_weight, 0.0, 0.995) * sim;
                    let m = tw * hc.a + (1.0 - tw) * w;
                    let csum = tw * hc.rgb * hc.a + (1.0 - tw) * color * w;
                    color = csum / max(m, 1e-6);
                    w = m;
                }
            }
        }
    }

    let out_pix = vec2i(gid.xy);
    textureStore(reflection, out_pix, vec4f(color, w));
    // 新历史：颜色是累积均值，a 是累积质量，视距是「本像素看见的表面」的视距。
    textureStore(hist_color_out, out_pix, vec4f(color, w));
    textureStore(hist_depth_out, out_pix, vec4f(prim_w, key_hit_w, 0.0, 0.0));
}
