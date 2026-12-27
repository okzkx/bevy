// 自发光三角形表跨端契约：生产者 `emissive_build.wgsl`（事件驱动、三角形并行）与
// `emissive_cdf.wgsl`（脏帧两级前缀和），消费者 `estimation.wgsl`（功率重要性采样）。
// Rust 镜像见 `ash_render_features::gi::resources::table_schema`。
// #import core/color_space
// #import core/instance
// #import lighting/brdf

// 一条自发光三角形（64B）。
struct EmissiveTriangle {
    // xyz = 世界空间第一个顶点；w = 三角形面积（平方米）。
    p0: vec4f,
    // xyz = v1 - v0；w = emissive_pack_u23(object_slot)。
    e1: vec4f,
    // xyz = v2 - v0；w = emissive_pack_u23((tri_idx << 2u) | (flip_winding << 1u) | double_sided)。
    e2: vec4f,
    // rgb = 物理域自发光平均辐亮度（与主合成 pass 曝光域对齐）；
    // w = 发光功率 Φ_i = area · max(luma(emissive.rgb), GI_EMISSIVE_FLUX_LUMA_MIN)。
    emissive: vec4f,
}

// 表容量（131,072 条 = 8 MiB VRAM；超限截断并在 dispatch_args[13] 记实溢出条数）。
const GI_EMISSIVE_CAPACITY: u32 = 131072u;
// 分块表上限（每块 64 个三角形，131,072 块覆盖 838 万自发光三角形）。
const GI_EMISSIVE_CHUNK_CAPACITY: u32 = 131072u;
const GI_EMISSIVE_CHUNK_TRIS: u32 = 64u;

// 两级前缀和 CDF 布局（共 131,072 + 256 + 4 = 131,332 个 f32）：
// - [0, 131072)         ：逐三角形包含前缀和 CDF
// - [131072, 131328)    ：256 个 block（每块 512 条）的块总和 / 独占块偏移
// - [131328]            ：全表总发光功率 total_flux（与 cdf[count - 1] 逐位一致）
const GI_EMISSIVE_CDF_BLOCK_ELEMS: u32 = 512u;
const GI_EMISSIVE_CDF_BLOCK_COUNT: u32 = 256u;
const GI_EMISSIVE_CDF_BLOCK_OFFSET: u32 = GI_EMISSIVE_CAPACITY;
const GI_EMISSIVE_CDF_TOTAL_INDEX: u32 = GI_EMISSIVE_CAPACITY + GI_EMISSIVE_CDF_BLOCK_COUNT;
const GI_EMISSIVE_FLUX_LUMA_MIN: f32 = 1e-4;
// 与主合成 pass 曝光域对齐：自发光进入物理辐射域的换算倍率与上限。
const EMISSIVE_TO_PHYSICAL: f32 = 1.0 / EXPOSURE;
const EMISSIVE_MAX_RADIANCE: f32 = 30000.0;
const EMISSIVE_MIN_AREA: f32 = 1e-6;
const EMISSIVE_MIN_LUMA: f32 = 1e-4;
// 自发光近场防除零平方距离下限（1 cm²），保留 <0.5 m 真实物理衰减与无偏 MIS。
const EMISSIVE_DIST_SQ_EPS: f32 = 1e-4;
// 用 [1.0, 2.0) 规格化浮点尾数（23 位）承载无符号整数，规避次正规数 FTZ 与 NaN 规约丢失位。
const EMISSIVE_PACK_BIAS: u32 = 0x3F800000u;
const EMISSIVE_PACK_MASK: u32 = 0x007FFFFFu;

fn emissive_pack_u23(v: u32) -> f32 {
    return bitcast<f32>(EMISSIVE_PACK_BIAS | (v & EMISSIVE_PACK_MASK));
}

fn emissive_unpack_u23(v: f32) -> u32 {
    return bitcast<u32>(v) & EMISSIVE_PACK_MASK;
}

// 材质自发光转物理辐射域并按最大分量等比保色削顶（拦截 NaN/+Inf，不褪色变白）。
fn emissive_clamp_physical(raw: vec3f) -> vec3f {
    if (any(raw != raw)) {
        return vec3f(0.0);
    }
    let safe = max(select(vec3f(1e30), raw, raw <= vec3f(1e30)), vec3f(0.0));
    let scaled = safe * EMISSIVE_TO_PHYSICAL;
    let peak = max(scaled.r, max(scaled.g, scaled.b));
    if (peak > EMISSIVE_MAX_RADIANCE) {
        return scaled * (EMISSIVE_MAX_RADIANCE / peak);
    }
    return scaled;
}

fn is_emissive_material(material: MaterialRecord) -> bool {
    return any(material.emissive.rgb > vec3f(0.0)) || material.tex_emissive != NO_TEXTURE;
}

fn emissive_radiance_luma(radiance: vec3f) -> f32 {
    return luma_rec709(max(radiance, vec3f(0.0)));
}

fn emissive_triangle_flux(area: f32, physical_radiance: vec3f) -> f32 {
    return max(area, 0.0) * max(emissive_radiance_luma(physical_radiance), GI_EMISSIVE_FLUX_LUMA_MIN);
}
