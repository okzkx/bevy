// Clustered 光源族：光源常驻表记录 + cluster 网格参数 + 逐 cluster 列表。
// 与 `ash_render_core::resident::tables::light_record`（64B LightRecord）逐字节对齐。

const LIGHT_TYPE_POINT: u32 = 0u;
const LIGHT_TYPE_SPOT: u32 = 1u;

// 光源记录（64B）：pos @0 / color @16 / flags @32 / cos_inner @36 / cos_outer @40 / dir @48。
struct LightRecord {
    pos_radius: vec4f,       // xyz 世界位置 + w 半径（米；≤0 = 已回收的空槽，跳过）
    color_intensity: vec4f,  // 颜色（rgb 线性）× 强度（w，candela 域）
    flags: u32,              // bit0 = shadow；bits 8..15 = type（0 点光 / 1 聚光）
    cos_inner: f32,          // 聚光内锥角余弦
    cos_outer: f32,          // 聚光外锥角余弦
    _pad0: u32,
    dir: vec4f,              // 聚光照射方向（世界单位向量，从灯指向受光面）
}

fn light_record_type(light: LightRecord) -> u32 {
    return (light.flags >> 8u) & 0xFFu;
}

// 聚光锥角衰减（光方向 light_to_point 为单位向量，从灯指向受光点）；点光恒返回 1.0。
fn light_spot_attenuation(light: LightRecord, light_to_point: vec3f) -> f32 {
    if (light_record_type(light) != LIGHT_TYPE_SPOT) {
        return 1.0;
    }
    let dir_len = length(light.dir.xyz);
    if (dir_len <= 1e-6) {
        return 0.0;
    }
    let spot_dir = light.dir.xyz / dir_len;
    let cd = dot(light_to_point, spot_dir);
    let inner = max(light.cos_inner, light.cos_outer + 1e-4);
    let t = clamp((cd - light.cos_outer) / (inner - light.cos_outer), 0.0, 1.0);
    return t * t;
}

// cluster 网格参数（160B）：view_proj @0 / inv_view_proj @64 / 标量 @128..。
struct ClusterParams {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    near: f32,
    far: f32,
    tiles_x: u32,
    tiles_y: u32,
    slices: u32,
    light_count: u32,
    extent_w: f32,
    extent_h: f32,
}

struct ClusterRecord {
    count: u32,
    indices: array<u32, 16>,  // MAX_PER_CLUSTER
}

const MAX_PER_CLUSTER: u32 = 16u;
const CLUSTER_TILE: f32 = 32.0;  // CLUSTER_TILE_SIZE（像素）

fn cluster_index(p: ClusterParams, pixel_xy: vec2f, view_depth: f32) -> u32 {
    let tile = vec2<u32>(pixel_xy / vec2f(CLUSTER_TILE));
    let tile_i = min(tile.x, p.tiles_x - 1u) + min(tile.y, p.tiles_y - 1u) * p.tiles_x;
    let ratio = p.far / p.near;
    let z = clamp(view_depth, p.near, p.far);
    let slice = min(u32(f32(p.slices) * log2(z / p.near) / log2(ratio)), p.slices - 1u);
    return tile_i + slice * p.tiles_x * p.tiles_y;
}
