// SCGI 体素格子线框视图（调试用，只读不写缓存）：把 Volume 的体素网格以世界空间线段形式
// 画在 LDR 目标上，直观看到级联、体素粗细、焦点对齐与偏移滚动。
//
// 画法：LINE_LIST，一个体素沿各轴的最小角棱画一条线段。整张网格不用顶点 buffer——VS 由
// `instance_index` 枚举"哪条棱"（总棱数 = cascades·res³·3），`vertex_index`（0/1）取这条棱的
// 两个端点。每个体素每轴只画最小角那条棱，相邻体素的共享棱不重复画。
//
// 体素存储槽是相机的滚动环形槽（storage = (floor(p/v)+res/2) mod res），但世界坐标由
// `volume_world_center` 从存储槽 + 当前偏移反算，因此画出来就是贴着世界、随相机滚动的网格。
//
// 深度：人工测试（与 patch_view 的方片同款）——片元把当前窗口深度和场景深度比，
// reverse-Z 下窗口深度小于场景深度 = 被几何挡住则丢弃。体素线贴着表面会被挡，正是想要的
// "网格被场景包裹"效果。
//
// 选项位（push.options）：bit0 = 保留；bit1 = 只画最细级（聚焦观察单个体素粗细）。
//
// 接口：set0 帧 UBO / set1 G-buffer（b3 depth）/ set2 GI 表 + UBO；
// push（var<immediate>，20B）：视图号 + 选项位 + 宽高 + 收缩比例（无尾部填充）。
// #import core/frame
// #import gi/cell
// #import gi/debug

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(3) var depth_tex: texture_2d<f32>;
@group(2) @binding(9) var<uniform> gi: GiUniforms;

struct PushWire {
    view: u32,
    // 位域：bit1 = 只画最细级（聚焦观察）；bit0 保留。
    options: u32,
    width: u32,
    height: u32,
    // 每条棱世界空间收敛到体素角点的比例：0 = 满格（正好贴体素边），趋近 0.5 = 线缩到
    // 体素中心的一小段。默认 0。
    shrink: f32,
}
var<immediate> push: PushWire;

// 级联亮度台阶（显示域）：细级亮、粗级暗，叠在一起也能分出来。
const WIRE_ALPHA: f32 = 0.55;

// 级联调色复用 `common/gi/debug.wgsl` 的 `cascade_color`（显示域），再乘随级联递减的亮度。
fn cascade_line_color(cascade: u32) -> vec3f {
    let c = cascade_color(cascade);
    let fade = 1.0 - 0.18 * f32(cascade);
    return c * fade;
}

// 第 instance_index 条棱 → (级联, 体素存储槽, 轴)。总棱数 = cascades·res³·3。
struct EdgeRef {
    cascade: u32,
    storage: vec3i,
    axis: u32,
}

fn edge_ref(instance_index: u32) -> EdgeRef {
    let res = u32(gi.volume.y);
    let cascades = u32(gi.volume.z);
    let per_cascade = res * res * res * 3u;
    var e: EdgeRef;
    e.cascade = min(instance_index / per_cascade, cascades - 1u);
    let local = instance_index - e.cascade * per_cascade;
    let axis = local % 3u;
    let voxel = local / 3u;
    e.axis = axis;
    // voxel 空间 [0, res)：x = voxel/res²、y = (voxel/res)%res、z = voxel%res（与 cell 行主序一致）。
    e.storage = vec3i(
        i32(voxel / (res * res)),
        i32((voxel / res) % res),
        i32(voxel % res),
    );
    return e;
}

// 存储槽 + 当前级联偏移 → 该体素最小角的世界坐标（体素中心再退半格）。
// storage 是环形槽，先换回体积坐标 pv（storage_to_volume），volume_world_center 要的是 pv。
fn voxel_corner_world(storage: vec3i, cascade: u32) -> vec3f {
    let res = i32(gi.volume.y);
    let voxel = voxel_size(gi.volume.x, cascade);
    let offset = vec3i(gi.cascade_offsets[cascade].xyz);
    let pv = storage_to_volume(storage, offset, res);
    // volume_world_center 给的是体素中心；最小角 = 中心 − 半格。
    return volume_world_center(pv, offset, voxel, res) - vec3f(voxel * 0.5);
}

struct WireOut {
    @builtin(position) clip: vec4f,
    @location(0) color: vec3f,
}

@vertex
fn vs_wire(
    @builtin(vertex_index) vertex_index: u32,
    @builtin(instance_index) instance_index: u32,
) -> WireOut {
    var out: WireOut;
    out.clip = vec4f(2.0, 2.0, 2.0, 1.0); // 退化：视口外，默认丢弃
    out.color = vec3f(0.0);

    let cascades = u32(gi.volume.z);
    let res = u32(gi.volume.y);
    let total_edges = cascades * res * res * res * 3u;
    if (instance_index >= total_edges) {
        return out;
    }
    let e = edge_ref(instance_index);

    // bit1：只画最细级（聚焦观察单个体素粗细）
    if ((push.options & 2u) != 0u && e.cascade != 0u) {
        return out;
    }

    let voxel = voxel_size(gi.volume.x, e.cascade);
    let corner = voxel_corner_world(e.storage, e.cascade);
    // 每条棱沿一条轴延伸一个体素边长；两条端点由 vertex_index 选（0 = 起点, 1 = 终点）。
    var dir = vec3f(0.0);
    switch e.axis {
        case 0u: { dir = vec3f(1.0, 0.0, 0.0); }
        case 1u: { dir = vec3f(0.0, 1.0, 0.0); }
        default: { dir = vec3f(0.0, 0.0, 1.0); }
    }
    // shrink 把整条棱往体素中心收：0 = 正好贴两侧角点（满格），越接近 0.5 棱越短。
    let shrink = clamp(push.shrink, 0.0, 0.5);
    let t = f32(vertex_index); // 0 = 起点, 1 = 终点
    let extent = voxel * (1.0 - 2.0 * shrink); // 收敛后的棱长
    let p = corner + dir * (voxel * shrink + extent * t);
    out.clip = frame.view_proj * vec4f(p, 1.0);
    out.color = cascade_line_color(e.cascade);
    return out;
}

@fragment
fn fs_wire(in: WireOut) -> @location(0) vec4f {
    let pixel = vec2i(i32(in.clip.x), i32(in.clip.y));
    if (pixel.x < 0 || pixel.y < 0 || pixel.x >= i32(push.width) || pixel.y >= i32(push.height)) {
        discard;
    }
    let scene_depth = textureLoad(depth_tex, pixel, 0).r;
    // reverse-Z：窗口深度更大 = 更近。线被场景几何挡住（线更远 = 更小）则丢弃；
    // 背景（深度 0）时线当作可见。
    if (scene_depth > 0.0 && in.clip.z < scene_depth) {
        discard;
    }
    return vec4f(display_to_linear(in.color), WIRE_ALPHA);
}
