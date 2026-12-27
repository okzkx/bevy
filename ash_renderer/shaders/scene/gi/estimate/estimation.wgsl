// 表面缓存辐射估计核心（compute，vkCmdDispatchIndirect 驱动紧凑活跃表）：
// - 半球采样采用均匀半球采样 + 标准 Ramamoorthi L1 辐照度 SH（L0=0.25、L1=0.50）：
//   无地平线 1/cos 方差爆炸、保掠射反弹能量与法线贴图对比度、常量天空严格守恒 E(n) = πL；
// - 方向光直接阴影采用 1-hit 硬件阴影射线（独立于 CSM 视锥裁剪与 PCF 漏光）；
// - 天空未命中直接采样纯净 IBL cubemap mip 0（消除每条 miss 射线的 16 步大气物理积分与 GGX 预滤波糊化）；
// - 命中材质补齐顶点色、金属度漫反射扣减、非均匀缩放余子式法线、距离 mip 与直中自发光 MIS；
// - 热路径剔除诊断累加与额外阴影射线，计数器经 workgroup 共享内存聚合后统一原子落账；
// - 仅更新 patch_statistics 的 mean/variance/update_count 字段，避免并发覆写 rank 1 心跳。
//
// 接口：
// - set0 b0：帧 UBO；
// - set1：GI 表（b0/b2..b6/b8..b13/b17..b20）；
// - set2：实例表（b0 对象记录 / b2 材质环）；
// - set3：光线求交集（b0 TLAS / b1 顶点池 / b2 索引池）；
// - set4：IBL 环境集（b0 env_cube / b1 ibl_sampler）；
// - set5：bindless 贴图与采样器数组。
enable wgpu_ray_query;
enable wgpu_binding_array;
// #import core/frame
// #import lighting/brdf
// #import gi/cell
// #import gi/lookup
// #import gi/sampling
// #import gi/light_sample
// #import gi/emissive
// #import gi/bounce
// #import lighting/cluster
// #import core/instance
// #import ray_tracing/raytracing
// #import ray_tracing/raytracing_alpha

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<storage, read> cell_patch: array<u32>;
@group(1) @binding(2) var<storage, read> patch_geometry: array<PatchGeometry>;
@group(1) @binding(3) var<storage, read_write> patch_irradiance0: array<PatchIrradiance>;
@group(1) @binding(4) var<storage, read_write> patch_irradiance1: array<PatchIrradiance>;
@group(1) @binding(5) var<storage, read_write> patch_statistics: array<PatchStatistics>;
@group(1) @binding(6) var<storage, read> patch_cell: array<u32>;
@group(1) @binding(8) var<storage, read_write> counters: array<atomic<u32>, 24>;
@group(1) @binding(9) var<uniform> gi: GiUniforms;
@group(1) @binding(10) var<storage, read> gi_lights: array<LightRecord>;
@group(1) @binding(11) var<storage, read> light_samples: array<LightSample>;
@group(1) @binding(12) var<storage, read> emissive_triangles: array<EmissiveTriangle>;
@group(1) @binding(13) var<storage, read_write> bounce_requests: array<BounceRequest>;
@group(1) @binding(17) var<storage, read> patch_dirty: array<vec4f>;
@group(1) @binding(18) var<storage, read> active_patches: array<u32>;
@group(1) @binding(19) var<storage, read> dispatch_args: array<u32, 16>;
@group(1) @binding(20) var<storage, read> emissive_cdf: array<f32>;
@group(2) @binding(0) var<storage, read> objects: array<ObjectRecord>;
@group(2) @binding(2) var<storage, read> materials: array<MaterialRecord>;
@group(3) @binding(0) var scene_tlas: acceleration_structure;
@group(3) @binding(1) var<storage, read> vertices: array<f32>;
@group(3) @binding(2) var<storage, read> indices: array<u32>;
@group(4) @binding(0) var env_cube: texture_cube<f32>;
@group(4) @binding(1) var ibl_sampler: sampler;
@group(5) @binding(0) var textures: binding_array<texture_2d<f32>>;
@group(5) @binding(1) var samplers: binding_array<sampler>;

const RAY_TMAX: f32 = 3.4e38;
const HIT_RADIANCE_MAX: f32 = 60000.0;
const EMISSIVE_NEE_MAX_CONTRIB: f32 = HIT_RADIANCE_MAX;
const PUNCTUAL_MIN_DIST_SQ: f32 = 0.04;
const SHADOW_RAY_TMIN: f32 = 0.002;
// 优先级主动相位轮转参数：新分配（update_count < 8）或检测到剧变（request > 0）每帧必估；
// 稳态收敛槽按 1/stride 跨帧均匀轮转。
const GI_PRIORITY_WARM_UPDATES: u32 = 8u;
const GI_COUNTER_SKY_OPEN_HITS: u32 = 20u;
const GI_COUNTER_SKY_OPEN_TOTAL: u32 = 21u;
const SKY_PROBE_RAYS: u32 = 64u;

var<workgroup> wg_rays: atomic<u32>;
var<workgroup> wg_hits: atomic<u32>;
var<workgroup> wg_patches: atomic<u32>;
var<workgroup> wg_samples: atomic<u32>;
var<workgroup> wg_bounce_hits: atomic<u32>;
var<workgroup> wg_bounce_misses: atomic<u32>;
var<workgroup> wg_sky_open: atomic<u32>;

// 未命中：采样纯净环境 cubemap mip 0；常量天空自检直返解析常量 L，零立方体量化误差。
fn environment_radiance(dir: vec3f) -> vec3f {
    if (frame.ibl_enabled == 0u) {
        return vec3f(0.0);
    }
    if (frame.sky_uniform.w > 0.5) {
        return frame.sky_uniform.rgb * frame.ibl_intensity;
    }
    let sampled = textureSampleLevel(env_cube, ibl_sampler, dir, 0.0).rgb;
    return max(sampled, vec3f(0.0)) * frame.ibl_intensity;
}

// 多跳自查询：细级联已有收敛估计时直接读取；细级联缺失或新槽（update_count == 0）时，
// 仅在级联交界窄带（相邻粗级联）或经真实几何切平面距离验证的同墙近邻粗槽回退，
// 防止 4m~16m 粗体素把室外强阳光跨薄墙倒灌进室内，同时消除细级新槽 1 帧闪黑。
fn cache_evaluate(
    p: vec3f,
    n: vec3f,
    write_second: bool,
    can_allocate: bool,
    next_rank: u32,
) -> vec3f {
    let res = u32(gi.volume.y);
    let cascades = u32(gi.volume.z);
    let c0 = resolve_cascade(gi.target_pos.xyz, p, gi.volume.x, res, cascades);
    if (c0 == INVALID_PATCH) {
        return vec3f(0.0);
    }
    let fine_voxel = voxel_size(gi.volume.x, c0);
    let key0 = lookup_cell_key_at_cascade(p, n, c0, gi.volume.x, res, gi.cascade_offsets);
    let cell = key0.cell;
    let fine_patch = cell_patch[cell];
    var patch_index = INVALID_PATCH;
    if (fine_patch != INVALID_PATCH && patch_statistics[fine_patch].update_count >= 1u) {
        patch_index = fine_patch;
    } else {
        if (fine_patch == INVALID_PATCH && can_allocate) {
            let cap = min(GI_BOUNCE_REQUEST_CAPACITY, GI_BOUNCE_REQUEST_FRAME_CAP);
            if (atomicLoad(&counters[GI_COUNTER_BOUNCE_REQUESTS]) < cap) {
                let request_slot = atomicAdd(&counters[GI_COUNTER_BOUNCE_REQUESTS], 1u);
                if (request_slot < cap) {
                    var request: BounceRequest;
                    request.cell = vec4u(cell, next_rank, 0u, 0u);
                    request.position = vec4f(p, 1.0);
                    request.normal = vec4f(n, 0.0);
                    bounce_requests[request_slot] = request;
                }
            }
        }
        let r0 = cascade_radius(fine_voxel, res);
        let in_transition_band = length(p - gi.target_pos.xyz) >= r0 * 0.88;
        let max_plane = 0.5 * fine_voxel;
        for (var c = c0 + 1u; c < cascades; c = c + 1u) {
            let k = lookup_cell_key_at_cascade(p, n, c, gi.volume.x, res, gi.cascade_offsets);
            let candidate = cell_patch[k.cell];
            if (candidate == INVALID_PATCH || patch_statistics[candidate].update_count < 1u) {
                continue;
            }
            let c_geo = patch_geometry[candidate];
            let c_n_raw = c_geo.normal.xyz;
            let c_n_len = length(c_n_raw);
            if (c_n_len <= 0.0) {
                continue;
            }
            let c_n = c_n_raw / c_n_len;
            if (dot(n, c_n) < 0.72) {
                continue;
            }
            let coarse_voxel = voxel_size(gi.volume.x, c);
            let delta = c_geo.position.xyz - p;
            let plane_dist = max(abs(dot(delta, n)), abs(dot(delta, c_n)));
            // 细级联严控平面距离防薄墙穿光；高分辨率下 c0==0 回退至次粗级联（coarse_voxel <= 1.0m）
            // 与中远级联相邻回退适度放宽弦高容差，降低 Ultra/High 离屏多跳未命中掉黑。
            let fine_next = c0 == 0u && c == 1u && coarse_voxel <= 1.0;
            let plane_limit = select(
                select(max_plane, 0.35 * coarse_voxel, fine_next),
                0.40 * coarse_voxel,
                c0 >= 1u && c == c0 + 1u,
            );
            let max_dist = 1.5 * coarse_voxel;
            let coplanar_near = plane_dist <= plane_limit && dot(delta, delta) <= max_dist * max_dist;
            let band_match = in_transition_band
                && c == c0 + 1u
                && plane_dist <= 0.5 * coarse_voxel;
            if (coplanar_near || band_match) {
                patch_index = candidate;
                break;
            }
        }
        if (patch_index == INVALID_PATCH) {
            if (fine_patch != INVALID_PATCH) {
                // 细级联已有待首帧估计的新槽且无更优粗槽时，退回读取其种子避免漏刷新心跳。
                patch_index = fine_patch;
            } else {
                atomicAdd(&wg_bounce_misses, 1u);
                return vec3f(0.0);
            }
        }
    }
    atomicAdd(&wg_bounce_hits, 1u);
    let hb = gi.frame.x & 0xFFFFu;
    if ((patch_statistics[patch_index].state & 0xFFu) >= 1u
        && patch_statistics[patch_index].heartbeat != hb) {
        patch_statistics[patch_index].heartbeat = hb;
    }
    // 多跳严格读取未空间滤波的乒乓主缓冲（b3/b4），阻断世界空间滤波回灌造成的跨跳递归糊化。
    var previous: PatchIrradiance;
    if (write_second) {
        previous = patch_irradiance0[patch_index];
    } else {
        previous = patch_irradiance1[patch_index];
    }
    return max(lookup_eval(previous, n), vec3f(0.0));
}

// 命中点向入射方向反射/发出的物理辐亮度：
// 1. 太阳直接光（1-hit 硬件阴影射线，无 CSM 视锥裁剪漏光）
// 2. 多跳表面缓存自查询
// 3. 命中自发光面时按 Veach Power Heuristic 与 NEE 做无偏 MIS
fn hit_radiance(
    hit: SceneHit,
    incident_dir: vec3f,
    light_dir: vec3f,
    emissive_count: u32,
    total_flux: f32,
    write_second: bool,
    can_allocate: bool,
    next_rank: u32,
) -> HitRadiance {
    let geo = hit_geometry(hit.instance_slot, hit.primitive, hit.bary);
    let material = materials[geo.material_index];
    // 单面网格命中背面（例如射穿闭合柱根或薄墙内部）判为无效样本，不计入采样分母，杜绝死黑格。
    let valid_face = hit.front_face || ((material.flags & MATERIAL_FLAG_DOUBLE_SIDED) != 0u);
    if (!valid_face) {
        return HitRadiance(vec3f(0.0), 0.0, false);
    }
    let world_pos = (hit.object_to_world * vec4f(geo.position, 1.0)).xyz;
    let cof = ray_cofactor_matrix(hit.object_to_world);
    var world_normal = safe_normalize(cof * geo.normal, -incident_dir);
    if (dot(world_normal, -incident_dir) < 0.0) {
        world_normal = -world_normal;
    }
    let face_raw = cof * geo.face_normal;
    let tri_area = 0.5 * length(face_raw);
    var face_normal = safe_normalize(face_raw, world_normal);
    if (dot(face_normal, -incident_dir) < 0.0) {
        face_normal = -face_normal;
    }

    let mip = clamp(2.0 + log2(max(hit.t, 0.25)), 1.5, 6.0);
    var albedo = material.base_color.rgb * geo.color.rgb;
    if (material.tex_base_color != NO_TEXTURE) {
        albedo = albedo * textureSampleLevel(
            textures[material.tex_base_color],
            samplers[material.sampler_index],
            geo.uv,
            mip,
        ).rgb;
    }
    var metallic = material.metallic;
    if (material.tex_metallic_roughness != NO_TEXTURE) {
        metallic = metallic * textureSampleLevel(
            textures[material.tex_metallic_roughness],
            samplers[material.sampler_index],
            geo.uv,
            mip,
        ).b;
    }
    let diffuse_albedo = min(albedo * (1.0 - saturate(metallic)), vec3f(0.97));

    var radiance = vec3f(0.0);
    var sun_radiance = vec3f(0.0);
    let no_l = max(dot(world_normal, light_dir), 0.0);
    // 二跳太阳同步校核几何面法线，并用毫米级阴影偏移防止薄顶/双层吊顶间隙穿背漏入室外强阳光。
    if (no_l > 0.0 && dot(face_normal, light_dir) > 0.0 && any(frame.light_color.rgb > vec3f(0.0))) {
        let shadow_origin = world_pos + face_normal * clamp(hit.t * 5e-4, 0.0005, 0.005);
        atomicAdd(&wg_rays, 1u);
        if (!trace_occluded_masked(shadow_origin, light_dir, GI_RAY_TMIN, RAY_TMAX, RAY_MASK)) {
            sun_radiance = diffuse_albedo * (1.0 / PI) * frame.light_color.rgb * no_l;
            radiance = sun_radiance;
        }
    }

    if (gi.estimation.z != 0u) {
        let cached = cache_evaluate(world_pos, face_normal, write_second, can_allocate, next_rank);
        radiance = radiance + diffuse_albedo * (1.0 / PI) * cached;
    }

    let emissive_intensity = gi.estimation_f.y;
    if (emissive_intensity > 0.0
        && (any(material.emissive.rgb > vec3f(0.0)) || material.tex_emissive != NO_TEXTURE)) {
        var em = material.emissive.rgb;
        if (material.tex_emissive != NO_TEXTURE) {
            // 自发光贴图常含 1~2 纹素细灯带，直中按 mip 0 精确采样防高 mip 将细灯带糊黑。
            em = em * textureSampleLevel(
                textures[material.tex_emissive],
                samplers[material.sampler_index],
                geo.uv,
                0.0,
            ).rgb;
        }
        let clean_em = max(em, vec3f(0.0));
        if (max(clean_em.r, max(clean_em.g, clean_em.b)) > 1e-4) {
            let hit_physical = emissive_clamp_physical(clean_em);
            let hit_emissive = hit_physical * emissive_intensity;
            var mis_w = 1.0;
            // 仅对未被 emissive_build 面积剔除的三角形做 MIS；用真实 d²（仅 1e-4 防除零）消除 <0.5m 近场黑洞。
            if (emissive_count > 0u && total_flux > 1e-6 && tri_area > 1e-6) {
                let cos_tri = max(abs(dot(face_normal, incident_dir)), 1e-4);
                let pdf_hemi = 1.0 / TWO_PI;
                let flux_hit = emissive_triangle_flux(tri_area, hit_physical);
                let p_tri_hit = flux_hit / total_flux;
                let pdf_nee = p_tri_hit * max(hit.t * hit.t, EMISSIVE_DIST_SQ_EPS)
                    / max(tri_area * cos_tri, 1e-8);
                mis_w = power_heuristic(pdf_hemi, pdf_nee);
            }
            radiance = radiance + hit_emissive * mis_w;
        }
    }
    return HitRadiance(
        gi_clamp_radiance(radiance, HIT_RADIANCE_MAX),
        luma_rec709(min(sun_radiance, vec3f(HIT_RADIANCE_MAX))),
        true,
    );
}

// 局部光重连接候选（纯算术评估产物，未打可见性射线）。
struct PunctualCandidate {
    radiance: vec3f,
    direction: vec3f,
    cos_n: f32,
    distance: f32,
}

// 点光/聚光间接反弹候选纯算术评估（零射线）：
// - 方向与距离统一以已抬升的 `origin` 为起点，彻底消除 `ray_offset` 引发的远距/粗级联自遮挡归零；
// - 把灯窗衰减、受光余弦与重连接余弦剔除全部提到遮挡射线之前，供 RIS 蓄水池筛选出最优 VPL 后仅打 1 条射线。
fn punctual_bounce_eval(
    sample_index: u32,
    origin: vec3f,
    normal: vec3f,
) -> PunctualCandidate {
    let empty = PunctualCandidate(vec3f(0.0), vec3f(0.0), 0.0, 0.0);
    let record = light_samples[sample_index];
    if (record.info.y == 0u) {
        return empty;
    }
    let to_hit = record.hit_pos.xyz - origin;
    let plane_distance = dot(normal, to_hit);
    if (plane_distance <= 0.002) {
        return empty;
    }
    let distance_squared = dot(to_hit, to_hit);
    if (distance_squared <= 1e-4) {
        return empty;
    }
    let reconnection_distance = sqrt(distance_squared);
    let direction = to_hit / reconnection_distance;
    let cos_n = dot(normal, direction);
    if (cos_n <= 0.0 || reconnection_distance <= 0.01) {
        return empty;
    }
    let cos_reconnection = max(dot(-direction, record.hit_normal.xyz), 0.0);
    if (cos_reconnection <= 0.0) {
        return empty;
    }
    let light = gi_lights[record.info.x];
    if (light.pos_radius.w <= 0.0) {
        return empty;
    }
    let light_to_hit = record.hit_pos.xyz - light.pos_radius.xyz;
    let light_distance_squared = max(dot(light_to_hit, light_to_hit), 1e-6);
    let light_direction = light_to_hit / sqrt(light_distance_squared);
    let cos_bounce = max(dot(-light_direction, record.hit_normal.xyz), 0.0);
    if (cos_bounce <= 0.0) {
        return empty;
    }
    let falloff = 1.0 / max(light.pos_radius.w * light.pos_radius.w, 1e-8);
    let window = getSquareFalloffAttenuation(light_distance_squared, falloff)
        * light_spot_attenuation(light, light_direction);
    if (window <= 0.0) {
        return empty;
    }
    let emitted = light.color_intensity.rgb * light.color_intensity.w * window;
    let reflected = record.albedo.rgb * (1.0 / PI) * emitted;
    let contribution = reflected
        * (cos_reconnection / max(distance_squared, PUNCTUAL_MIN_DIST_SQ))
        * record.hit_normal.w;
    let clamped = gi_clamp_radiance(contribution, HIT_RADIANCE_MAX);
    if (all(clamped == vec3f(0.0))) {
        return empty;
    }
    return PunctualCandidate(clamped, direction, cos_n, reconnection_distance);
}

// 在单调递增包含前缀和 CDF 上二分查找首个 `emissive_cdf[idx] > flux_goal` 的三角形下标。
fn emissive_cdf_sample(u: f32, emissive_count: u32, total_flux: f32) -> u32 {
    let flux_goal = clamp(u, 0.0, GI_ONE_MINUS_EPSILON) * total_flux;
    var lo = 0u;
    var hi = emissive_count - 1u;
    while (lo < hi) {
        let mid = lo + ((hi - lo) >> 1u);
        if (emissive_cdf[mid] <= flux_goal) {
            lo = mid + 1u;
        } else {
            hi = mid;
        }
    }
    return lo;
}

// 自发光面积采样（NEE）：按功率概率 p_tri 选中三角形后用无 sqrt 低畸变重心采样、
// 单面背面剔除、真实 d² 立体角 PDF（保持 <0.5 m 近场无偏 MIS）与贴图精确重心 UV 采样。
fn emissive_area_sample(
    record: EmissiveTriangle,
    p_tri: f32,
    u_secondary: vec2f,
    origin: vec3f,
    patch_normal: vec3f,
) -> NeeSample {
    let empty = NeeSample(vec3f(0.0), vec3f(0.0), 0.0, 0.0);
    // 无 sqrt 低畸变正方形→三角形均匀映射，保持 R2 二维低差异分层性。
    var b1 = u_secondary.x;
    var b2 = u_secondary.y;
    if (b1 + b2 > 1.0) {
        b1 = 1.0 - b1;
        b2 = 1.0 - b2;
    }
    let b0 = 1.0 - b1 - b2;
    let point = record.p0.xyz + record.e1.xyz * b1 + record.e2.xyz * b2;
    let to_point = point - origin;
    let distance_squared = dot(to_point, to_point);
    if (distance_squared <= EMISSIVE_DIST_SQ_EPS) {
        return empty;
    }
    let distance = sqrt(distance_squared);
    let direction = to_point / distance;
    let cos_n = dot(patch_normal, direction);
    if (cos_n <= 0.0 || distance <= 0.01) {
        return empty;
    }
    let triangle_normal = cross(record.e1.xyz, record.e2.xyz);
    let normal_length = length(triangle_normal);
    if (!(normal_length > 0.0)) {
        return empty;
    }
    let object_slot = emissive_unpack_u23(record.e1.w);
    let packed = emissive_unpack_u23(record.e2.w);
    let double_sided = (packed & 1u) != 0u;
    let flip_winding = (packed & 2u) != 0u;
    let tri_idx = packed >> 2u;
    var tri_n = triangle_normal / normal_length;
    if (flip_winding) {
        tri_n = -tri_n;
    }
    // 单面灯板仅朝正面发射（dot(tri_n, -direction) > 0），消除灯板背面穿墙漏光。
    let cos_signed = dot(tri_n, -direction);
    let cos_triangle = select(cos_signed, abs(cos_signed), double_sided);
    if (!(cos_triangle > 1e-4)) {
        return empty;
    }
    let tmax = distance * 0.999 - 0.002;
    if (tmax > SHADOW_RAY_TMIN) {
        atomicAdd(&wg_rays, 1u);
        if (trace_occluded_masked(origin, direction, SHADOW_RAY_TMIN, tmax, RAY_MASK)) {
            return empty;
        }
    }
    // 贴图自发光在遮挡通过后按真实重心 UV 精确采样并保色削顶；纯色自发光直用预计算值。
    var em_radiance = record.emissive.rgb;
    let obj = objects[object_slot];
    let mat = materials[obj.material_index];
    if (mat.tex_emissive != NO_TEXTURE && tri_idx * 3u + 2u < obj.index_count) {
        let base = obj.first_index + tri_idx * 3u;
        let o0 = (indices[base] + obj.vertex_base) * RAY_VERTEX_STRIDE_F32;
        let o1 = (indices[base + 1u] + obj.vertex_base) * RAY_VERTEX_STRIDE_F32;
        let o2 = (indices[base + 2u] + obj.vertex_base) * RAY_VERTEX_STRIDE_F32;
        let uv0 = vec2f(vertices[o0 + 6u], vertices[o0 + 7u]);
        let uv1 = vec2f(vertices[o1 + 6u], vertices[o1 + 7u]);
        let uv2 = vec2f(vertices[o2 + 6u], vertices[o2 + 7u]);
        let uv = uv0 * b0 + uv1 * b1 + uv2 * b2;
        // 按三角形自身 UV 纹素足迹派生 mip：近场（<1.5m）保留重心局部细节，远场平滑收拢到
        // 与 emissive_build 同源的预积分足迹 mip，避免大图集内 1~2% 细灯带因单点踩黑丢失能量。
        let tex_dims = vec2f(textureDimensions(textures[mat.tex_emissive], 0));
        let duv1 = (uv1 - uv0) * tex_dims;
        let duv2 = (uv2 - uv0) * tex_dims;
        let texel_area = 0.5 * abs(duv1.x * duv2.y - duv1.y * duv2.x);
        let max_mip = f32(max(textureNumLevels(textures[mat.tex_emissive]), 1u) - 1u);
        let tri_mip = clamp(0.5 * log2(max(texel_area * 0.25, 1.0)), 0.0, max_mip);
        let em_mip = mix(max(tri_mip - 2.0, 0.0), tri_mip, smoothstep(0.15, 1.5, distance));
        let tex_em = textureSampleLevel(
            textures[mat.tex_emissive],
            samplers[mat.sampler_index],
            uv,
            em_mip,
        ).rgb;
        em_radiance = emissive_clamp_physical(mat.emissive.rgb * tex_em);
    }
    let denom = max(distance_squared, EMISSIVE_DIST_SQ_EPS);
    // 贴图自发光在 MIS 权重侧对齐 hit_radiance 的逐点通量代理，保障单位分解 w_nee + w_hemi = 1；
    // 估计器无偏分母仍在调用侧除以真实抽样概率 p_tri。
    let p_tri_mis = select(
        p_tri,
        p_tri * (emissive_triangle_flux(record.p0.w, em_radiance) / max(record.emissive.w, 1e-12)),
        mat.tex_emissive != NO_TEXTURE,
    );
    let pdf_nee = p_tri_mis * denom / max(record.p0.w * cos_triangle, 1e-8);
    return NeeSample(em_radiance * (cos_triangle / denom), direction, cos_n, pdf_nee);
}

fn is_near_dirty_box(p: vec3f) -> bool {
    let count = min(gi.scene_gate.z, 24u);
    for (var i = 0u; i < count; i = i + 1u) {
        let sphere = patch_dirty[i];
        let d = p - sphere.xyz;
        if (dot(d, d) <= sphere.w * sphere.w) {
            return true;
        }
    }
    return false;
}

fn estimate_patch(gid_x: u32) {
    let capacity = u32(gi.volume.w);
    let active_count = min(dispatch_args[3], capacity);
    if (gid_x >= active_count) {
        return;
    }
    let patch_idx = active_patches[gid_x];
    if (patch_idx >= capacity) {
        return;
    }
    let cell = patch_cell[patch_idx];
    if (cell == INVALID_PATCH || cell_patch[cell] != patch_idx) {
        return;
    }
    let write_second = (gi.frame.x & 1u) == 1u;
    if (write_second) {
        patch_irradiance1[patch_idx] = patch_irradiance0[patch_idx];
    } else {
        patch_irradiance0[patch_idx] = patch_irradiance1[patch_idx];
    }
    let stats = patch_statistics[patch_idx];
    let rank = stats.state & 0xFFu;
    var old_count = stats.update_count;
    let geometry = patch_geometry[patch_idx];
    let position = geometry.position.xyz;
    let normal_raw = geometry.normal.xyz;
    let len_normal = length(normal_raw);
    if (len_normal <= 0.0) {
        return;
    }
    let normal = normal_raw / len_normal;
    // 动态物体移动邻域（含移动前后两态包围球）：温和回退至 min(old_count, 8) 兼顾响应与无沸腾，
    // 脏球外继续正常轮转更新，不硬冻结 1m 外投射阴影与多跳反弹。
    var in_dirty_box = false;
    if (gi.scene_gate.x != 0u && is_near_dirty_box(position)) {
        old_count = min(old_count, 8u);
        in_dirty_box = true;
    }
    // 优先级主动相位轮转：新分配槽、移动邻域或强瞬态响应窗口内每帧必估；温和变动期对受影响格将步长减半，
    // 稳态与不受影响的密闭室内格严格按 1/stride 轮转。
    let strong_boost = gi.scene_gate.w != 0u;
    let strong_t = saturate(f32(gi.scene_gate.w) / 16.0);
    let sun_resp = saturate(gi.estimation_f.z);
    let scene_resp = saturate(gi.estimation_f.w);
    let patch_sun_w = select(clamp(stats.mean.w, 0.0, 1.0), 1.0, old_count < 4u);
    let patch_global_drive = max(scene_resp, sun_resp * patch_sun_w);
    let is_priority = old_count < GI_PRIORITY_WARM_UPDATES || strong_boost || in_dirty_box;
    let cell_seed = low_bias_hash_32(cell);
    let stride = max(gi.estimation_l.z, 1u);
    let effective_stride = select(
        stride,
        max(stride / 2u, 1u),
        !is_priority && patch_global_drive > 0.04 && stride > 1u,
    );
    if (!is_priority && effective_stride > 1u) {
        if (cell_seed % effective_stride != gi.frame.x % effective_stride) {
            return;
        }
    }

    // 轮转期用连续轮次 `frame / effective_stride` 驱动 R2 下标，防止跳帧采样与 R2 常量发生数论共振塌缩。
    let turn_index = select(
        gi.frame.x,
        gi.frame.x / effective_stride,
        !is_priority && effective_stride > 1u,
    );
    let samples = max(gi.estimation.x, 1u);
    let warmup = max(gi.estimation.y, 1u);
    let warm = old_count == 0u && rank == 0u;
    var sample_count = samples;
    var sample_offset = samples * (turn_index + warmup);
    if (warm) {
        sample_count = samples * warmup;
        sample_offset = (turn_index + 1u) * samples;
    }

    let res_u = u32(gi.volume.y);
    let cells_per_cascade = res_u * res_u * res_u * BUCKETS_PER_CELL;
    let cell_c = cell / cells_per_cascade;
    let cell_rem = cell % cells_per_cascade;
    let cell_plane = cell_rem / BUCKETS_PER_CELL;
    let cell_b = cell_rem % BUCKETS_PER_CELL;
    let cell_sx = cell_plane / (res_u * res_u);
    let cell_sy = (cell_plane / res_u) % res_u;
    let cell_sz = cell_plane % res_u;
    let spatial_phase = gi_spatial_blue_noise_phase(cell_sx, cell_sy, cell_sz, cell_c, cell_b, cell);
    var rng = gi_r2_init_spatial(spatial_phase, sample_offset);
    let normal_basis = gi_tangent_basis(normal);
    let cam_dist = length(frame.camera_pos.xyz - position);
    let ray_offset = gi_ray_origin_offset(gi.volume.x, cam_dist);
    let ray_tmin = GI_RAY_TMIN;
    let origin = position + normal * ray_offset;
    let light_dir = safe_light_dir(frame.dir_to_light.xyz);
    let can_allocate = (gi.frame.z & 1u) != 0u && gi.ring.w != 0u && rank == 0u;
    let next_rank = 1u;
    let emissive_count = min(dispatch_args[12], GI_EMISSIVE_CAPACITY);
    var total_flux = 0.0;
    if (emissive_count > 0u) {
        let raw_total = emissive_cdf[emissive_count - 1u];
        if (raw_total > 1e-6 && raw_total < 1e30) {
            total_flux = raw_total;
        }
    }

    var accumulator = gi_rgbl1_zero();
    var local_hits = 0u;
    var valid_samples = 0u;
    var sky_misses = 0u;
    var sun_sample_luma = 0.0;
    var total_sample_luma = 0.0;
    for (var i = 0u; i < sample_count; i = i + 1u) {
        let u = gi_r2_sample2(rng, 0u);
        let dir = uniform_hemisphere_sample_basis(u, normal_basis);
        gi_r2_next(&rng);
        let hit = trace_scene_masked(origin, dir, ray_tmin, RAY_TMAX, RAY_MASK, RAY_FLAG_NONE);
        if (hit.hit) {
            let hr = hit_radiance(
                hit,
                dir,
                light_dir,
                emissive_count,
                total_flux,
                write_second,
                can_allocate,
                next_rank,
            );
            if (hr.valid) {
                gi_project_uniform_hemi(&accumulator, hr.total, dir);
                sun_sample_luma = sun_sample_luma + hr.sun_luma;
                total_sample_luma = total_sample_luma + luma_rec709(hr.total);
                valid_samples = valid_samples + 1u;
            }
            local_hits = local_hits + 1u;
        } else {
            sky_misses = sky_misses + 1u;
            let sky = environment_radiance(dir);
            let sky_l = luma_rec709(sky);
            gi_project_uniform_hemi(&accumulator, sky, dir);
            sun_sample_luma = sun_sample_luma + sky_l;
            total_sample_luma = total_sample_luma + sky_l;
            valid_samples = valid_samples + 1u;
        }
    }
    atomicAdd(&wg_rays, sample_count);
    if (local_hits > 0u) {
        atomicAdd(&wg_hits, local_hits);
    }
    // 全部半球样本皆命中单面背面时保留历史估计，不写入 0 污染缓存。
    if (valid_samples == 0u) {
        return;
    }
    atomicAdd(&wg_patches, 1u);
    atomicAdd(&wg_samples, valid_samples);

    // 均匀半球路已完成标准 Ramamoorthi 系数折叠，按有效样本数归一化（排除单面背面无效命中）。
    var estimate = gi_rgbl1_scale(accumulator, 1.0 / f32(valid_samples));

    // 第二路（点光/聚光间接反弹 NEE + 纯算术 RIS 蓄水池重采样）：
    // 每个样本纯算术筛选 M=4（High/Ultra M=8）个 VPL，仅对胜出 1 个高贡献 VPL 发射重连接遮挡射线，
    // 零额外射线开销且保持数学无偏（W = weight_sum / (M · p_hat_win)）。
    var nee_l0_sum = vec3f(0.0);
    let light_sample_count = gi.estimation_l.y;
    if (light_sample_count > 0u && gi.estimation_l.x > 0u) {
        let ris_m = min(select(4u, 8u, samples >= 4u), light_sample_count);
        var light_rng = gi_r2_init(cell_seed ^ 0x517CC1B7u, sample_offset * ris_m);
        var punctual = gi_rgbl1_zero();
        for (var i = 0u; i < sample_count; i = i + 1u) {
            var weight_sum = 0.0;
            var win_p_hat = 0.0;
            var win = PunctualCandidate(vec3f(0.0), vec3f(0.0), 0.0, 0.0);
            for (var m = 0u; m < ris_m; m = m + 1u) {
                let u_pick = gi_r2_float(light_rng, 0u);
                gi_r2_next(&light_rng);
                let pick = min(u32(u_pick * f32(light_sample_count)), light_sample_count - 1u);
                let cand = punctual_bounce_eval(pick, origin, normal);
                if (cand.cos_n <= 0.0) {
                    continue;
                }
                // 目标函数与 Ramamoorthi L0+L1 在法向上的能量成正比，且有界避免掠射尖峰；
                // 替换阈值使用按 (patch, sample, m) 独立哈希的随机源，避免 R2 跨步相位锁定偏置。
                let p_hat = max(luma_rec709(cand.radiance), 1e-6) * (0.25 + 0.50 * cand.cos_n);
                weight_sum = weight_sum + p_hat;
                let coin_seed = (cell_seed ^ 0x9E3779B9u)
                    + ((sample_offset + i) * ris_m + m) * 0x85EBCA6Bu;
                let u_coin = gi_uint_to_float01(low_bias_hash_32(coin_seed));
                if (u_coin * weight_sum < p_hat) {
                    win = cand;
                    win_p_hat = p_hat;
                }
            }
            if (weight_sum > 0.0 && win_p_hat > 0.0) {
                let tmax = win.distance * 0.999 - 0.002;
                var occluded = false;
                if (tmax > SHADOW_RAY_TMIN) {
                    atomicAdd(&wg_rays, 1u);
                    occluded = trace_occluded_masked(origin, win.direction, SHADOW_RAY_TMIN, tmax, RAY_MASK);
                }
                if (!occluded) {
                    let ris_w = weight_sum / (f32(ris_m) * win_p_hat);
                    let contrib = gi_clamp_radiance(win.radiance * ris_w, HIT_RADIANCE_MAX);
                    gi_project_nee(&punctual, contrib, win.direction);
                }
            }
        }
        let inv_samples = 1.0 / f32(sample_count);
        gi_rgbl1_add_scaled(&estimate, punctual, inv_samples);
        nee_l0_sum = nee_l0_sum + punctual.l0 * inv_samples;
    }

    // 第三路（自发光功率重要性采样 NEE + Veach MIS）。
    let emissive_intensity = gi.estimation_f.y;
    if (emissive_count > 0u && total_flux > 1e-6 && emissive_intensity > 0.0) {
        var emissive_rng = gi_r2_init(cell_seed ^ 0x2545F491u, sample_offset);
        var emissive_acc = gi_rgbl1_zero();
        for (var i = 0u; i < sample_count; i = i + 1u) {
            let primary = gi_r2_sample2(emissive_rng, 0u);
            let secondary = gi_r2_sample2(emissive_rng, 1u);
            gi_r2_next(&emissive_rng);
            let pick = emissive_cdf_sample(primary.x, emissive_count, total_flux);
            let record = emissive_triangles[pick];
            let flux = record.emissive.w;
            if (!(flux > 0.0)) {
                continue;
            }
            let p_tri = flux / total_flux;
            let s = emissive_area_sample(record, p_tri, secondary, origin, normal);
            if (s.cos_n <= 0.0 || all(s.radiance == vec3f(0.0))) {
                continue;
            }
            let pdf_hemi = 1.0 / TWO_PI;
            let mis_w = power_heuristic(s.pdf_nee, pdf_hemi);
            let weight = (record.p0.w / p_tri) * emissive_intensity * mis_w;
            let contrib = gi_clamp_radiance(s.radiance * weight, EMISSIVE_NEE_MAX_CONTRIB);
            gi_project_nee(&emissive_acc, contrib, s.direction);
        }
        let inv_samples = 1.0 / f32(sample_count);
        gi_rgbl1_add_scaled(&estimate, emissive_acc, inv_samples);
        nee_l0_sum = nee_l0_sum + emissive_acc.l0 * inv_samples;
    }

    var previous: PatchIrradiance;
    if (write_second) {
        previous = patch_irradiance0[patch_idx];
    } else {
        previous = patch_irradiance1[patch_idx];
    }
    var old_estimate = gi_rgbl1_zero();
    old_estimate.l0 = previous.l0.xyz;
    old_estimate.l1x = previous.l1x.xyz;
    old_estimate.l1y = previous.l1y.xyz;
    old_estimate.l1z = previous.l1z.xyz;

    let short_hysteresis = gi.estimation_f.x;
    let short_cap = clamp(short_hysteresis, 0.5, 0.99);
    let update_max = gi.frame.w;
    let new_estimate_update_count = max((valid_samples + samples - 1u) / samples, 1u);
    let new_count = min(old_count + new_estimate_update_count, update_max);
    let old_mean = stats.mean.xyz;
    let old_sun_exp = clamp(stats.mean.w, 0.0, 1.0);
    let old_rel_var = clamp(stats.variance.xyz, vec3f(0.0), vec3f(16.0));
    let old_sky_vis = clamp(stats.variance.w, 0.0, 1.0);
    var short_weight = 0.0;
    if (old_count != 0u) {
        short_weight = min(
            f32(old_count) / f32(old_count + new_estimate_update_count),
            short_cap,
        );
    }
    let new_l0_short = mix(estimate.l0, old_mean, vec3f(short_weight));
    // 太阳/天空占比在统一 L0 辐照度口径下纳入局部光与自发光 NEE 亮度，避免室内人造光区误判高太阳权重。
    let inv_valid = 1.0 / f32(valid_samples);
    let instant_sky_vis = clamp(f32(sky_misses) * inv_valid, 0.0, 1.0);
    let new_sky_vis = select(
        mix(old_sky_vis, instant_sky_vis, 0.15),
        instant_sky_vis,
        old_count == 0u,
    );
    let sun_l0_luma = sun_sample_luma * inv_valid * GI_SH_L0_HEMI;
    let hemi_l0_luma = total_sample_luma * inv_valid * GI_SH_L0_HEMI;
    let nee_l0_luma = luma_rec709(max(nee_l0_sum, vec3f(0.0)));
    let instant_sun_share = clamp(sun_l0_luma / max(hemi_l0_luma + nee_l0_luma, 1e-3), 0.0, 1.0);
    let new_sun_exp = select(
        mix(old_sun_exp, instant_sun_share, 0.15),
        instant_sun_share,
        old_count == 0u,
    );

    // Welford 无偏相对方差（(x - old_mean) * (x - new_mean) / ref_scale²）：
    // 跨室内外保持无量纲一致且消除单边差值平方低估，并用当帧新方差计算 rel_sigma。
    let ref_scale = max(max(abs(old_mean), abs(new_l0_short)), vec3f(0.25));
    let delta_old = (estimate.l0 - old_mean) / ref_scale;
    let delta_new = (estimate.l0 - new_l0_short) / ref_scale;
    let rel_var_sample = clamp(max(delta_old * delta_new, vec3f(0.0)), vec3f(0.0), vec3f(16.0));
    let new_rel_var = select(
        mix(rel_var_sample, old_rel_var, vec3f(short_cap)),
        vec3f(0.0),
        old_count == 0u,
    );

    let long_luma = luma_rec709(max(old_estimate.l0, vec3f(0.0)));
    let short_luma = luma_rec709(max(new_l0_short, vec3f(0.0)));
    let rel_drift = abs(short_luma - long_luma) / max(max(long_luma, short_luma), 0.25);
    let rel_sigma = sqrt(clamp((new_rel_var.x + new_rel_var.y + new_rel_var.z) * (1.0 / 3.0), 0.0, 16.0));
    let local_change = smoothstep(max(0.20, rel_sigma * 0.65), max(0.75, rel_sigma * 1.80), rel_drift);
    let high_sig_drift = smoothstep(max(0.35, rel_sigma * 2.5), max(0.85, rel_sigma * 4.0), rel_drift);
    let strong_boost_w = strong_t * max(scene_resp, patch_sun_w);

    let blended = filter_temporally_variance_guided(
        short_hysteresis,
        new_estimate_update_count,
        old_count,
        estimate,
        old_estimate,
        update_max,
        strong_boost_w,
        patch_global_drive,
        local_change,
        high_sig_drift,
    );

    var out: PatchIrradiance;
    out.l0 = vec4f(blended.l0, 0.0);
    out.l1x = vec4f(blended.l1x, 0.0);
    out.l1y = vec4f(blended.l1y, 0.0);
    out.l1z = vec4f(blended.l1z, 0.0);
    if (write_second) {
        patch_irradiance1[patch_idx] = out;
    } else {
        patch_irradiance0[patch_idx] = out;
    }

    // 只写归属于估计的字段，禁止整结构体覆写以免踩掉并发多跳刷新的 rank 1 心跳；variance.w 存纯几何天空可见度。
    patch_statistics[patch_idx].mean = vec4f(new_l0_short, new_sun_exp);
    patch_statistics[patch_idx].variance = vec4f(new_rel_var, new_sky_vis);
    patch_statistics[patch_idx].request = select(0u, 1u, strong_boost);
    patch_statistics[patch_idx].update_count = new_count;
}

@compute @workgroup_size(64)
fn cs_main(
    @builtin(global_invocation_id) gid: vec3u,
    @builtin(local_invocation_id) lid: vec3u,
) {
    if (lid.x == 0u) {
        atomicStore(&wg_rays, 0u);
        atomicStore(&wg_hits, 0u);
        atomicStore(&wg_patches, 0u);
        atomicStore(&wg_samples, 0u);
        atomicStore(&wg_bounce_hits, 0u);
        atomicStore(&wg_bounce_misses, 0u);
        atomicStore(&wg_sky_open, 0u);
    }
    workgroupBarrier();

    // 仅 workgroup 0 全部 64 线程并行从相机向上半球（仰角约 6°~90°）发射 1-hit 硬件遮挡射线，
    // 统计纯几何天空开放度供昼夜校色室内协同，完全解耦太阳仰角与自发光亮度，零额外回读。
    if (gid.x < SKY_PROBE_RAYS) {
        let fi = (f32(gid.x) + 0.5) / f32(SKY_PROBE_RAYS);
        let y = 0.10 + 0.90 * fi;
        let r = sqrt(max(1.0 - y * y, 0.0));
        let phi = GOLDEN_ANGLE * f32(gid.x);
        let dir = vec3f(cos(phi) * r, y, sin(phi) * r);
        if (!trace_occluded_masked(frame.camera_pos.xyz, dir, 0.05, RAY_TMAX, RAY_MASK)) {
            atomicAdd(&wg_sky_open, 1u);
        }
    }

    estimate_patch(gid.x);

    workgroupBarrier();
    if (lid.x == 0u) {
        if (gid.x == 0u) {
            atomicAdd(&counters[GI_COUNTER_SKY_OPEN_HITS], atomicLoad(&wg_sky_open));
            atomicAdd(&counters[GI_COUNTER_SKY_OPEN_TOTAL], SKY_PROBE_RAYS);
        }
        let r = atomicLoad(&wg_rays);
        if (r > 0u) {
            atomicAdd(&counters[9], r);
        }
        let h = atomicLoad(&wg_hits);
        if (h > 0u) {
            atomicAdd(&counters[10], h);
        }
        let p = atomicLoad(&wg_patches);
        if (p > 0u) {
            atomicAdd(&counters[12], p);
        }
        let s = atomicLoad(&wg_samples);
        if (s > 0u) {
            atomicAdd(&counters[13], s);
        }
        let bh = atomicLoad(&wg_bounce_hits);
        if (bh > 0u) {
            atomicAdd(&counters[GI_COUNTER_BOUNCE_HITS], bh);
        }
        let bm = atomicLoad(&wg_bounce_misses);
        if (bm > 0u) {
            atomicAdd(&counters[GI_COUNTER_BOUNCE_MISSES], bm);
        }
    }
}
