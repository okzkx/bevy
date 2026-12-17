// 半分辨率 SSAO：读 G-buffer 的全分辨率深度/法线，在每个半分辨率像素上做
// 世界空间半球采样，用「期望视深 vs 实际视深」判遮挡，输出半分辨率 AO（r32float）。
//
// 口径：
// - 深度/法线按全分辨率坐标 (2x, 2y) 取——半分辨率像素左上角那一个全分辨率格子；
//   关档时合成端不读这张图，所以这半像素偏移只影响质量判定，不影响逐字节回归。
// - 4 个方向 × steps 步：方向角用 IGN（像素 + 帧号）旋转，4 个方向均匀铺开 90°；
//   仰角按 z = (i + 0.5) / steps 铺满半球，半径 r = radius_m · (i + 1) / steps。
// - 命中判定：采样点投影回屏幕读场景视深，`expected_w > actual_w + bias` 才算遮蔽。
//   视深取投影后 `clip.w`（透视下即沿视线方向的正距离），与调试图 MODE_DEPTH 同口径。
// - 再加一层距离带（thickness）上限：`expected_w - actual_w < 2·radius_m` 才算遮蔽，
//   防止掠射面邻点误判成遮挡导致大面积泛黑。
// - 天空（reverse-Z 深度 <= 1e-6）与投影到屏幕外的采样点直接跳过。
//
// 输出：ao = saturate(1 - intensity · occluded / (4 · steps))。关档不录本 dispatch，
// 合成端绑 1×1 白图，乘 1.0 逐字节恒等。
// #import core/frame
// #import core/math

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var ao_half: texture_storage_2d<r32float, write>;

struct PushSsao {
    full_w: u32,
    full_h: u32,
    radius_m: f32,
    bias: f32,
    intensity: f32,
    steps: u32,
    frame: u32,
    // bit0 = 全分辨率诊断模式（判定线 4 的半/全对照）：按全分辨率像素中心采样、
    // 写进绑在 b0 的全分辨率图；正常渲染为 0（半分辨率 + 上采样）。
    flags: u32,
}

var<immediate> push: PushSsao;

// Interleaved Gradient Noise：同帧内相邻像素的旋转角不同，把 4 方向×steps 的采样
// 图案打散成近似均匀的半球覆盖（不做时域累积，见边界）。
fn ign(pixel: vec2u, frame_index: u32) -> f32 {
    let p = vec2f(pixel) + vec2f(0.5) + f32(frame_index & 63u);
    return ign_noise(p);
}

fn basis_from_normal(n: vec3f) -> mat3x3f {
    let up = select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(n.y) > 0.99);
    let t = normalize(cross(up, n));
    let b = cross(n, t);
    return mat3x3f(t, b, n);
}

fn ssao_tap_occluded(
    clip: vec4f,
    inv_row3: vec4f,
    full_f: vec2f,
    full_hi: vec2f,
    max_delta: f32,
) -> u32 {
    if (clip.w <= 0.0) {
        return 0u;
    }
    let ndc = clip.xy / clip.w;
    let suv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (suv.x < 0.0 || suv.x >= 1.0 || suv.y < 0.0 || suv.y >= 1.0) {
        return 0u;
    }
    let spix = vec2i(clamp(suv * full_f, vec2f(0.0), full_hi));
    let sd = textureLoad(depth_tex, spix, 0).r;
    if (sd <= 1e-6) {
        return 0u;
    }
    let inv_w = dot(inv_row3, vec4f(ndc, sd, 1.0));
    if (inv_w <= 1e-12) {
        return 0u;
    }
    let delta = clip.w - 1.0 / inv_w;
    return select(0u, 1u, delta > push.bias && delta < max_delta);
}

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let full = vec2u(push.full_w, push.full_h);
    let full_res = (push.flags & 1u) != 0u;
    let half = vec2u((push.full_w + 1u) / 2u, (push.full_h + 1u) / 2u);
    let bound = select(half, full, full_res);
    if (gid.x >= bound.x || gid.y >= bound.y) {
        return;
    }
    let pix = select(gid.xy * 2u, gid.xy, full_res);
    let depth = textureLoad(depth_tex, vec2i(pix), 0).r;
    // reverse-Z 的 0 = 远平面（天空）：不遮蔽。
    if (depth <= 1e-6) {
        textureStore(ao_half, vec2i(gid.xy), vec4f(1.0, 0.0, 0.0, 0.0));
        return;
    }

    let uv = (vec2f(pix) + vec2f(0.5)) / vec2f(full);
    let world = world_from_depth(uv, depth, frame.inv_view_proj);
    // 两面法线：旗面/布片这类单面写深度、法线朝背面的物体，半球会全开进墙里，
    // 整片 AO 被算成 0。AO 只关心「可见这一面外侧的半球」，所以法线按视线翻正。
    let v = safe_normalize(frame.camera_pos.xyz - world, vec3f(0.0, 0.0, 1.0));
    let n_raw = safe_normalize(textureLoad(normal_tex, vec2i(pix), 0).xyz, vec3f(0.0, 1.0, 0.0));
    let n = face_forward(n_raw, v);
    let basis = basis_from_normal(n);
    // 旋转相位：正常按帧号轮换；诊断模式（flags bit1）冻结到 0，且用 pix/2 索引，
    // 让半分辨率像素 (x,y) 与全分辨率像素 (2x,2y) 拿到同一组采样方向（判定线 4 的对照口径）。
    let frozen = (push.flags & 2u) != 0u;
    let seed_index = select(push.frame, 0u, frozen);
    let seed = ign(pix / 2u, seed_index) * 2.0 * PI;
    let steps = max(push.steps, 1u);
    let inv_row3 = vec4f(
        frame.inv_view_proj[0].w,
        frame.inv_view_proj[1].w,
        frame.inv_view_proj[2].w,
        frame.inv_view_proj[3].w,
    );
    // 循环外预旋转正交切基并投影到裁剪空间：4 个正交方向互为 90°/反向，
    // 把 4×steps 次 cos/sin 与 mat4×vec4 压到仅 2 次三角函数 + 4 次矩阵乘。
    let cs = cos(seed);
    let sn = sin(seed);
    let axis_u = basis[0] * cs + basis[1] * sn;
    let axis_v = -basis[0] * sn + basis[1] * cs;
    let clip_origin = frame.view_proj * vec4f(world, 1.0);
    let clip_u = frame.view_proj * vec4f(axis_u, 0.0);
    let clip_v = frame.view_proj * vec4f(axis_v, 0.0);
    let clip_n = frame.view_proj * vec4f(basis[2], 0.0);
    let full_f = vec2f(full);
    let full_hi = full_f - vec2f(1.0);
    let inv_steps = 1.0 / f32(steps);
    let max_delta = 2.0 * push.radius_m;

    var occluded = 0u;
    var i = 0u;
    loop {
        if (i >= steps) {
            break;
        }
        let t = (f32(i) + 0.5) * inv_steps;
        let sin_t = sqrt(max(1.0 - t * t, 0.0));
        let r = push.radius_m * (f32(i) + 1.0) * inv_steps;
        let clip_base = clip_origin + clip_n * (r * t);
        let du = clip_u * (r * sin_t);
        let dv = clip_v * (r * sin_t);
        occluded = occluded
            + ssao_tap_occluded(clip_base + du, inv_row3, full_f, full_hi, max_delta)
            + ssao_tap_occluded(clip_base + dv, inv_row3, full_f, full_hi, max_delta)
            + ssao_tap_occluded(clip_base - du, inv_row3, full_f, full_hi, max_delta)
            + ssao_tap_occluded(clip_base - dv, inv_row3, full_f, full_hi, max_delta);
        i = i + 1u;
    }

    // 掠射面自遮挡的收尾：屏幕空间 AO 在「视线几乎贴住表面」的区域会把同面邻点
    // 算成遮挡，掠射角本来就不该有强遮蔽，这里按 n·V 平滑淡出，让掠射面回到 1.0。
    let ndv = saturate(dot(n, v));
    let fade = smoothstep(0.05, 0.30, ndv);
    let occ = f32(occluded) / f32(4u * steps);
    let ao = mix(1.0, saturate(1.0 - push.intensity * occ), fade);
    // AO 下限 0.2：避免缝隙/双面几何把环境项压成纯黑斑。
    let ao_floor = max(ao, 0.2);
    textureStore(ao_half, vec2i(gid.xy), vec4f(ao_floor, 0.0, 0.0, 0.0));
}
