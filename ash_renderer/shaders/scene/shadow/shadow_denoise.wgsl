// 阴影遮罩轻量双边空间去噪 Pass（High/Ultra 档可选）：
// 3×3 深度 + 法线引导边缘保持滤波，消除宽半影与抖动过渡带残余高频颗粒，保住几何锐边。
// #import core/fullscreen

@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(0) var raw_shadow_mask: texture_2d<f32>;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let dims = vec2<i32>(vec2u(textureDimensions(raw_shadow_mask)));
    let center = clamp(vec2<i32>(i32(in.clip.x), i32(in.clip.y)), vec2<i32>(0), dims - vec2<i32>(1));
    let center_d = textureLoad(depth_tex, center, 0).r;
    let center_v = textureLoad(raw_shadow_mask, center, 0).r;
    if (center_d <= 0.0) {
        return vec4f(center_v, 0.0, 0.0, 1.0);
    }
    let center_n = normalize(textureLoad(normal_tex, center, 0).xyz + vec3f(1e-6));

    var sum = center_v * 4.0;
    var wsum = 4.0;
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            if (dx == 0 && dy == 0) {
                continue;
            }
            let p = clamp(center + vec2<i32>(dx, dy), vec2<i32>(0), dims - vec2<i32>(1));
            let d = textureLoad(depth_tex, p, 0).r;
            if (d <= 0.0) {
                continue;
            }
            let n = normalize(textureLoad(normal_tex, p, 0).xyz + vec3f(1e-6));
            // 相对深度权重 + 法线点积权重：跨墙/跨物体边界自动截断，不糊边
            let rel_d = abs(d - center_d) / max(center_d, 1e-5);
            let w_d = exp(-rel_d * 40.0);
            let nd = max(dot(center_n, n), 0.0);
            let nd2 = nd * nd;
            let nd4 = nd2 * nd2;
            let w_n = nd4 * nd4;
            let w_s = select(1.0, 2.0, dx == 0 || dy == 0);
            let w = w_d * w_n * w_s;
            sum = sum + textureLoad(raw_shadow_mask, p, 0).r * w;
            wsum = wsum + w;
        }
    }
    return vec4f(clamp(sum / max(wsum, 1e-5), 0.0, 1.0), 0.0, 0.0, 1.0);
}
