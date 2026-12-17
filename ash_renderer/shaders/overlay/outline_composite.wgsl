// 选中物体全屏外轮廓合成着色器（显示域叠画，挂在 SMAA neighborhood 之后、调试线与 UI 之前）：
// 对单通道剪影掩码做圆盘邻域外扩边缘提取：
// - 物体剪影内部直接丢弃（纯外轮廓，不脏画面质感）；
// - 邻域命中前景可见像素（mask > 0.75）：按高亮色实亮抗锯齿描边；
// - 仅邻域命中被遮挡像素（0.25 < mask <= 0.75）：按 occluded_alpha 画柔和半透透视轮廓；
// - 不受 Bloom、自动曝光与色调映射干扰，无锐角法线外扩裂缝。
//
// 接口：
// - set0（OUTLINE_MASK_SET_DESC）：b0 outline_mask（R8_UNORM）
// - push（32B，FRAGMENT）：width / height / radius_px / occluded_alpha / color_rgb / pad
// #import core/fullscreen
// #import post/color_space

@group(0) @binding(0) var outline_mask: texture_2d<f32>;

struct OutlineCompositePush {
    width: u32,
    height: u32,
    radius_px: f32,
    occluded_alpha: f32,
    color_r: f32,
    color_g: f32,
    color_b: f32,
    _pad: f32,
}
var<immediate> push: OutlineCompositePush;

fn load_mask_clamped(p: vec2i, max_coord: vec2i) -> f32 {
    let q = clamp(p, vec2i(0, 0), max_coord);
    return textureLoad(outline_mask, q, 0).r;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let w = i32(push.width);
    let h = i32(push.height);
    let px = vec2i(i32(in.clip.x), i32(in.clip.y));
    if (px.x < 0 || px.y < 0 || px.x >= w || px.y >= h) {
        discard;
    }
    let max_coord = vec2i(max(w - 1, 0), max(h - 1, 0));

    // 纯外轮廓：物体剪影内部像素直接跳过，保持原 PBR 着色毫发无损。
    let center = load_mask_clamped(px, max_coord);
    if (center > 0.25) {
        discard;
    }

    let radius = clamp(push.radius_px, 1.0, 6.0);
    let r = clamp(i32(ceil(radius)), 1, 6);
    let max_r2 = (radius + 0.75) * (radius + 0.75);

    var min_vis_dist = 1000.0;
    var min_occ_dist = 1000.0;

    for (var dy = -r; dy <= r; dy = dy + 1) {
        for (var dx = -r; dx <= r; dx = dx + 1) {
            if (dx == 0 && dy == 0) {
                continue;
            }
            let d2 = f32(dx * dx + dy * dy);
            if (d2 > max_r2) {
                continue;
            }
            let m = load_mask_clamped(px + vec2i(dx, dy), max_coord);
            if (m > 0.75) {
                min_vis_dist = min(min_vis_dist, sqrt(d2));
            } else if (m > 0.25) {
                min_occ_dist = min(min_occ_dist, sqrt(d2));
            }
        }
    }

    let edge_limit = radius + 0.5;
    var rgb = vec3f(push.color_r, push.color_g, push.color_b);
    var alpha = 0.0;

    if (min_vis_dist <= edge_limit) {
        let cov = clamp(edge_limit - min_vis_dist, 0.0, 1.0);
        alpha = cov * 0.96;
    } else if (min_occ_dist <= edge_limit && push.occluded_alpha > 0.001) {
        let cov = clamp(edge_limit - min_occ_dist, 0.0, 1.0);
        rgb = rgb * 0.85;
        alpha = cov * clamp(push.occluded_alpha, 0.0, 1.0);
    } else {
        discard;
    }

    if (alpha <= 0.001) {
        discard;
    }
    return vec4f(srgb_decode(rgb), alpha);
}
