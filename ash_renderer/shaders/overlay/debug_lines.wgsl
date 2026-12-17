// 3D 调试线框着色器（显示域叠画，挂在 SMAA neighborhood 之后、UI 之前）：
// 绘制世界空间 LINE_LIST 调试线（光源 Gizmo 等），片元读取只读场景深度做反向 Z 对比：
// - 前景可见：全亮清晰；
// - 被几何遮挡：按 occluded_alpha 降为低透明度虚透效果（<= 0.001 时直接丢弃）。
//
// 接口：set0 帧 UBO / set1 G-buffer 采样集（b3 depth_tex）；push 16B（FRAGMENT）。
// 顶点输入 16B：@location(0) pos vec3f + @location(1) color vec4f（UNORM 解包，sRGB 显示色 + alpha）。
// #import core/frame
// #import post/color_space

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;

struct DebugLinePush {
    width: u32,
    height: u32,
    occluded_alpha: f32,
    depth_bias: f32,
}
var<immediate> push: DebugLinePush;

struct LineOut {
    @builtin(position) clip: vec4f,
    @location(0) color: vec4f,
}

@vertex
fn vs_main(
    @location(0) pos: vec3f,
    @location(1) color: vec4f,
) -> LineOut {
    var out: LineOut;
    out.clip = frame.view_proj * vec4f(pos, 1.0);
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: LineOut) -> @location(0) vec4f {
    let pixel = vec2i(i32(in.clip.x), i32(in.clip.y));
    if (pixel.x < 0 || pixel.y < 0 || pixel.x >= i32(push.width) || pixel.y >= i32(push.height)) {
        discard;
    }
    let scene_depth = textureLoad(depth_tex, pixel, 0).r;
    // reverse-Z：深度值越大越近，背景深度为 0。加微小正向偏移防贴面线框与几何体 z-fighting。
    let occluded = scene_depth > 0.0 && (in.clip.z + push.depth_bias) < scene_depth;
    var rgb = in.color.rgb;
    var alpha = in.color.a;
    if (occluded) {
        if (push.occluded_alpha <= 0.001) {
            discard;
        }
        rgb = rgb * 0.85;
        alpha = alpha * clamp(push.occluded_alpha, 0.0, 1.0);
    }
    if (alpha <= 0.001) {
        discard;
    }
    // 交换链为 B8G8R8A8_SRGB，ROP 写出时自动编码 sRGB；此处先解回线性域避免双重 gamma。
    return vec4f(srgb_decode(rgb), alpha);
}
