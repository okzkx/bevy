// Hi-Z 遮挡测试（compute，在视锥剔除之后、indirect 组装之前）：逐实例做"AABB 投屏 vs
// 前帧深度金字塔"保守判定。被完全遮挡的实例把视锥标记清零（marks = 视锥 ∧ 遮挡，
// instanceCount=0），遮挡独立标记 occ[slot] 只进诊断读数（分列视锥/遮挡剔除量）。
// CPU 参照见 `ash_render_base::visibility::resources::hiz_math::occluded_reverse_z`
// 与 `ash_render_base::visibility::config::occlusion::aabb_screen_rect`。
//
// 判定语义：
// - 投屏：任一角点 w ≤ 0（在相机平面背后/过近）→ 恒判可见（透视除法无意义）；
//   px = (ndc·(0.5,−0.5)+0.5)×屏幕，Y 翻转与归约的像素网格同一映射，tile 寻址自洽。
// - 物体深度 = 8 角点 NDC z 的 MAX（盒上 z/w 的极值在角点）= 深度值上界，用它判"最近点
//   都在挡板之后"恒保守。z_max > 1（越过近平面）时 occluder ≤ 1 < z_max 恒不剔除，无需
//   clamp。
// - mip 层 = ceil(log2(AABB 像素最大边))：该层 tile 边长 ≥ AABB/2，AABB 每轴至多跨 2
//   tile → 左上对齐的 2×2 tile 必覆盖 AABB；tile 比 AABB 大时多覆盖的像素只会拉低 min，
//   更保守。
// - 判定：obj_max < min(4 tap) → 剔除（reverse-Z：值小 = 远）。等号 = 可见；背景像素
//   深度 0 → occluder = 0 → 恒不剔除。
//
// 接口：group(0) = 实例表（b0 对象表 / b1 模型环 / b3 视锥标记 read_write / b6 遮挡标记
// read_write，组号见 cull.wgsl）；group(1) b0 = Hi-Z 金字塔全链采样视图（独立小布局）；
// push（var<immediate>，80B）：view_proj + screen + bound。
//
// 每 invocation 读写互不重叠的 marks[slot]/occ[slot]，普通 store 无需原子；bound 外的
// 槽不写。相机跳变/金字塔未就绪等情况 Rust 侧整段跳过本 dispatch，b3 保持视锥纯结果，
// b6 由 host 填全可见。
// #import core/instance

@group(0) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(0) @binding(1) var<storage, read> models: array<mat4x4f>;
@group(0) @binding(3) var<storage, read_write> marks: array<u32>;
@group(0) @binding(6) var<storage, read_write> occ: array<u32>;

@group(1) @binding(0) var hiz: texture_2d<f32>;

var<immediate> push: PushOcclusion;
struct PushOcclusion {
    // 本帧相机 view_proj（列主序，与帧 UBO 同一矩阵约定）。
    view_proj: mat4x4f,
    // 屏幕像素尺寸（swapchain extent，金字塔 mip 0 为半分辨率 max(screen/2, 1)）。
    screen: vec2<f32>,
    // dispatch 上界 = 实例槽 bump bound。
    bound: u32,
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let slot = gid.x;
    if slot >= push.bound {
        return;
    }
    let frustum_visible = marks[slot];
    let occl = occlusion_verdict(slot);
    occ[slot] = occl;
    marks[slot] = frustum_visible & occl;
}

// 单实例保守遮挡判定：1 = 未能证明被遮挡（可见），0 = 全身被挡。
fn occlusion_verdict(slot: u32) -> u32 {
    let rec = objects[slot];
    let mvp = push.view_proj * models[slot];
    let rect = project_aabb_screen_rect(rec, mvp, push.screen);
    if (!rect.valid) {
        return 1u;
    }
    // mip 层选择：金字塔从半分辨率（2px tile）起建，mip 0 对应 2px 步长，
    // 对 ceil(log2(max(max_px, 1.0))) 减 1 并钳至 [0, levels - 1]。
    let levels = u32(textureNumLevels(hiz));
    let max_px = max(rect.px_max.x - rect.px_min.x, rect.px_max.y - rect.px_min.y);
    let wanted = u32(ceil(log2(max(max_px, 1.0))));
    let shifted = select(0u, wanted - 1u, wanted > 0u);
    let level = min(shifted, levels - 1u);
    let level_i = i32(level);
    let dims_l = max(vec2<u32>(textureDimensions(hiz, level_i)), vec2<u32>(1u, 1u));
    // 按 2×2 归约的真实幂次步长 2^(level+1) 寻址左上角 tile，消除非 2 幂分辨率的浮点比例漂移错杀。
    let last = dims_l - vec2<u32>(1u);
    let tile = min(vec2<u32>(max(rect.px_min, vec2f(0.0))) >> vec2<u32>(level + 1u), last);
    let t1 = min(tile + vec2<u32>(1u, 0u), last);
    let t2 = min(tile + vec2<u32>(0u, 1u), last);
    let t3 = min(tile + vec2<u32>(1u), last);
    let a = textureLoad(hiz, tile, level_i).x;
    let b = textureLoad(hiz, t1, level_i).x;
    let c = textureLoad(hiz, t2, level_i).x;
    let d = textureLoad(hiz, t3, level_i).x;
    let occluder = min(min(a, b), min(c, d));
    let occluded = rect.depth_max < occluder;
    return select(1u, 0u, occluded);
}
