// 实例表记录族：与 `ash_render_core::resident::tables::instance_records` 的打包逐字节同序，
// 记录尺寸由 `HOST_LAYOUT_GATE` 编译期与运行期共同互证。

// 对象表记录（48B）：基准 mesh 引脚 + 材质索引 + 局部包围盒。
struct ObjectRecord {
    first_index: u32,
    index_count: u32,
    vertex_base: u32,
    material_index: u32,
    aabb_min: vec4f,
    aabb_max: vec4f,
}

// 材质记录（80B）：base_color @0 / PBR 标量 @16..28 / 贴图槽 @28..48（自发光在前，
// 其余四张随后）/ 采样器 @48 / alpha 模式 @52 / 裁切阈值 @56 / 自发光因子 @64。
// 贴图槽缺席为 NO_TEXTURE；base_color 恒在场（缺席走 fallback 白图）。
struct MaterialRecord {
    base_color: vec4f,
    metallic: f32,
    perceptual_roughness: f32,
    reflectance: f32,
    tex_emissive: u32,
    tex_base_color: u32,
    tex_normal: u32,
    tex_metallic_roughness: u32,
    tex_occlusion: u32,
    sampler_index: u32,
    alpha_mode: u32,
    alpha_cutoff: f32,
    // 材质标志位（bit0 = MATERIAL_FLAG_DOUBLE_SIDED），同时把 emissive 推到 64B 对齐位置
    flags: u32,
    // 自发光因子（线性域，rgb 有效；w 未用）。用 vec4 占满尾部 16B，与宿主
    // [f32; 4] 逐字节对齐（vec3<f32> 同样按 16 对齐，插字段时容易被推到下一个
    // 16B 槽位，导致跨端偏移错位）
    emissive: vec4f,
}

// 材质 alpha 模式（与宿主 ALPHA_MODE_* 同值域）。
const ALPHA_MODE_OPAQUE: u32 = 0u;
const ALPHA_MODE_MASK: u32 = 1u;
const ALPHA_MODE_BLEND: u32 = 2u;
// 材质标志位（与宿主 MATERIAL_FLAG_* 同值域）。
const MATERIAL_FLAG_DOUBLE_SIDED: u32 = 1u;

// 是否进透明层（与宿主 material_is_transparent 同口径）：blend 族恒透明；opaque
// 保留 factor alpha<1 的兜底；mask 行恒走不透明 pass 的片元裁切。
fn material_is_transparent(mat: MaterialRecord) -> bool {
    if (mat.alpha_mode == ALPHA_MODE_BLEND) {
        return true;
    }
    return mat.alpha_mode == ALPHA_MODE_OPAQUE && mat.base_color.a < 1.0;
}

// LOD 变体条目（12B）：绘制引脚三元组；index_count = 0 为未驻留哨兵。
struct LodEntry {
    first_index: u32,
    index_count: u32,
    vertex_base: u32,
}

// VkDrawIndexedIndirectCommand 的字节镜像（20B，字段序 = 规范定义序；
// vertexOffset 在规范里是 int32）。
struct IndirectCommand {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    vertex_offset: i32,
    first_instance: u32,
}

// 贴图槽缺席哨兵（宿主 NO_TEXTURE_INDEX）。
const NO_TEXTURE: u32 = 0xFFFFFFFFu;
// 每实例 LOD 条目数（宿主 MAX_LOD_LEVELS；LOD 表按它直址）。
const MAX_LOD_LEVELS: u32 = 4u;
// 交错顶点池单顶点步长的 f32 数量（宿主 VERTEX_STRIDE = 36B：pos 3 + norm 3 + uv 2 + color 1）。
const RAY_VERTEX_STRIDE_F32: u32 = 9u;
// 透明命令环容量（与宿主 `ash_render_base::transparent::config::TRANSPARENT_CAPACITY` 同源）。
const TRANSPARENT_CAPACITY: u32 = 16384u;

// 局部包围盒第 k 个角点（k ∈ 0..8，bit2/bit1/bit0 = x/y/z 取 max）。世界保守盒
// 与投屏都按 8 角点逐个变换，与宿主 `conservative_world_aabb` 逐位可比。
fn aabb_corner(rec: ObjectRecord, k: u32) -> vec3f {
    return vec3f(
        select(rec.aabb_min.x, rec.aabb_max.x, (k & 4u) != 0u),
        select(rec.aabb_min.y, rec.aabb_max.y, (k & 2u) != 0u),
        select(rec.aabb_min.z, rec.aabb_max.z, (k & 1u) != 0u),
    );
}

// 经模型矩阵变换后的世界保守包围盒。
struct WorldAabb {
    min: vec3f,
    max: vec3f,
}

// 8 角点逐个变换推导世界保守包围盒（视锥剔除与阴影命令构建共用）。
fn transform_world_aabb(rec: ObjectRecord, model: mat4x4f) -> WorldAabb {
    var wmin = vec3f(1e30);
    var wmax = vec3f(-1e30);
    for (var k = 0u; k < 8u; k = k + 1u) {
        let p = (model * vec4f(aabb_corner(rec, k), 1.0)).xyz;
        wmin = min(wmin, p);
        wmax = max(wmax, p);
    }
    return WorldAabb(wmin, wmax);
}

// 8 角点投屏裁剪矩形：任一角点 w <= 0 时 valid = false（跨越或位于相机平面背后）。
struct ScreenRect {
    valid: bool,
    px_min: vec2f,
    px_max: vec2f,
    depth_max: f32,
}

// 8 角点直乘 MVP 并钳制进屏幕范围（Hi-Z 遮挡与 LOD 选档共用，Y 翻转与金字塔像素网格同源）。
fn project_aabb_screen_rect(rec: ObjectRecord, mvp: mat4x4f, screen: vec2f) -> ScreenRect {
    var px_min = vec2f(1e30);
    var px_max = vec2f(-1e30);
    var depth_max = -1e30;
    for (var k = 0u; k < 8u; k = k + 1u) {
        let clip = mvp * vec4f(aabb_corner(rec, k), 1.0);
        if (clip.w <= 0.0) {
            return ScreenRect(false, vec2f(0.0), vec2f(0.0), 1.0);
        }
        let ndc = clip.xy / clip.w;
        let px = (ndc * vec2f(0.5, -0.5) + vec2f(0.5)) * screen;
        px_min = min(px_min, px);
        px_max = max(px_max, px);
        depth_max = max(depth_max, clip.z / clip.w);
    }
    return ScreenRect(
        true,
        clamp(px_min, vec2f(0.0), screen),
        clamp(px_max, vec2f(0.0), screen),
        depth_max,
    );
}

// 视锥平面保守测试：取沿平面法线最远的正顶点，若仍落在半空间外则整盒完全不可见。
fn aabb_outside(pl: vec4f, wmin: vec3f, wmax: vec3f) -> bool {
    let p = vec3f(
        select(wmin.x, wmax.x, pl.x >= 0.0),
        select(wmin.y, wmax.y, pl.y >= 0.0),
        select(wmin.z, wmax.z, pl.z >= 0.0),
    );
    return dot(pl.xyz, p) + pl.w < 0.0;
}
