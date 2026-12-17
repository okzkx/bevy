// 反射解析（半分辨率 compute）：邻域夹取 + 时域累积。
//
// 步进 pass（ssr.wgsl）只写两张原始结果（RGBA16F 命中色/权重、R32F 命中面视距键），
// 本 pass 把它们与「上一帧同奇偶历史」合成成最终反射图，写回另一张历史颜色图
// （`history_color[1-parity]`），合成 pass 直接采样它。这样最终反射图不复用额外目标。
//
// 为什么必须拆成两个 pass：步进是「每 texel 独立、逐线程写」的 compute，同 dispatch 内
// 读不到邻居（同 texel 也可能被其他线程写）；邻域夹取必须等整张原始结果写完后才有意义。
//
// 邻域夹取：历史色被夹到「本像素 3×3 邻域命中色的 AABB」内。它挡的是颜色层面的鬼影
// ——快速相机运动引起的 disocclusion、粒子/半透明反射、光照突变；对「相机不动、物体动」
// 由命中面视距门控（hd.y vs key）负责，那是另一条判据。
//
// 夹取只在 sim < 1（历史置信度已因几何变化下降）时启用：静止且完全命中时，历史是同批
// 颜色的时域平均，把它夹回单帧邻域范围等于把平滑结果重新拽回单帧噪声。
//
// 历史有效性两条：
//   r 通道 = 本像素看见的表面点视距：挡相机移动 / 遮挡变化；
//   g 通道 = 命中面视距的钥匙对比：挡反射里物体的移动。
// 只有本帧有命中（w > 0）时才夹取历史色；w = 0 的 texel 只让权重按 tw 衰减，颜色保持，
// 避免「未命中帧把颜色按 (1-tw) 拉向 0」造成边界梳齿。

// #import core/frame
// #import lighting/ssr

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var raw_tex: texture_2d<f32>;
@group(2) @binding(1) var key_tex: texture_2d<f32>;
@group(2) @binding(2) var hist_color_tex: texture_2d<f32>;
@group(2) @binding(3) var hist_depth_tex: texture_2d<f32>;
@group(2) @binding(4) var color_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(5) var depth_out: texture_storage_2d<rg32float, write>;

var<immediate> push: PushSsr;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let half = vec2u(max(push.half_w, 1u), max(push.half_h, 1u));
    if (gid.x >= half.x || gid.y >= half.y) {
        return;
    }
    let half_f = vec2f(half);
    let full = vec2f(f32(max(push.full_w, 1u)), f32(max(push.full_h, 1u)));
    let dims = textureDimensions(raw_tex);
    let p = vec2i(gid.xy);

    // 本帧原始结果。
    let raw = textureLoad(raw_tex, p, 0);
    let key = textureLoad(key_tex, p, 0).r;
    var color = raw.rgb;
    var w = raw.a;

    // 时域锚点：本像素看见的表面点（不含抖动，屏幕位置逐帧对齐）。
    let uv_c = (vec2f(gid.xy) + vec2f(0.5)) / half_f;
    let pix_c = vec2i(clamp(uv_c * full, vec2f(0.0), full - vec2f(1.0)));
    let depth_c = textureLoad(depth_tex, pix_c, 0).r;
    var surf_c = vec3f(0.0);
    var prim_w = 0.0;
    if (depth_c > 1e-6) {
        surf_c = world_from_depth(uv_c, depth_c, frame.inv_view_proj);
        prim_w = world_view_w(frame.view_proj, surf_c);
    }

    let tw_in = clamp(push.temporal_weight, 0.0, 0.995);
    if (tw_in > 0.0 && prim_w > 0.0) {
        let pc = push.prev_view_proj * vec4f(surf_c, 1.0);
        if (pc.w > 1e-4) {
            let puv = clip_to_uv(pc);
            if (puv.x >= 0.0 && puv.x <= 1.0 && puv.y >= 0.0 && puv.y <= 1.0) {
                let hdim = vec2f(textureDimensions(hist_color_tex));
                let hp = vec2i(clamp(puv * hdim, vec2f(0.0), hdim - vec2f(1.0)));
                let hd = textureLoad(hist_depth_tex, hp, 0);
                if (hd.x > 0.0 && abs(hd.x - prim_w) <= max(0.02, prim_w * 0.01)) {
                    // 命中面一致性：静止时同一反射点视距逐帧不变；物体一动差值是米级。
                    var sim = 1.0;
                    if (key <= 0.0 && hd.y > 0.0) {
                        sim = 0.0;
                    } else if (key > 0.0 && hd.y > 0.0) {
                        let d_hit = abs(hd.y - key);
                        let near = max(0.25, key * 0.03);
                        let far = max(1.0, key * 0.15);
                        sim = 1.0 - smoothstep(near, far, d_hit);
                    }
                    let tw = tw_in * sim;
                    if (tw > 0.0) {
                        var hc = textureLoad(hist_color_tex, hp, 0);
                        // 仅当历史置信度下降且本帧命中时才扫 3×3 邻域做颜色 AABB 夹取，省掉静止与未命中像素的 9 次采样。
                        if (w > 1e-4 && sim < 0.999) {
                            let dims_hi = vec2i(dims) - vec2i(1, 1);
                            var mn = raw.rgb;
                            var mx = raw.rgb;
                            for (var dy = -1; dy <= 1; dy = dy + 1) {
                                for (var dx = -1; dx <= 1; dx = dx + 1) {
                                    if (dx == 0 && dy == 0) {
                                        continue;
                                    }
                                    let q = clamp(p + vec2i(dx, dy), vec2i(0, 0), dims_hi);
                                    let r = textureLoad(raw_tex, q, 0);
                                    if (r.a > 1e-4) {
                                        mn = min(mn, r.rgb);
                                        mx = max(mx, r.rgb);
                                    }
                                }
                            }
                            hc = vec4f(clamp(hc.rgb, mn, mx), hc.a);
                        }
                        // 质量加权平均：m 收敛成该 texel 的命中率，边界由 m 平滑过渡。
                        let m = tw * hc.a + (1.0 - tw) * w;
                        let csum = tw * hc.rgb * hc.a + (1.0 - tw) * color * w;
                        color = csum / max(m, 1e-6);
                        w = m;
                    }
                }
            }
        }
    }

    textureStore(color_out, p, vec4f(color, w));
    textureStore(depth_out, p, vec4f(prim_w, key, 0.0, 0.0));
}
