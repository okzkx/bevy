// GlobalProbe 16 桶投影（compute 单入口，16 组 × 64 线程工作组归约）：
// 每组认领 1 个方向桶，64 线程并行在桶中心方向的半球上均匀采样预滤波 cubemap mip 2.0，
// 累积标准 Ramamoorthi 辐照度 L1 投影（A0·Y00²=0.25、A1·Y1²=0.50），写 16×4 vec4
//（每条 RGBL1：l0 / l1x / l1y / l1z，w 未用），采 mip 2.0 避免太阳移动引起桶值闪跳。
//
// 接口：b0 = 全链 cube 采样（需在 prefilter 写完 mip 2 后执行）、b1 = 采样器、
// b2 = 16 桶 buffer。dispatch = 16（每组 64 线程对应一个桶）。
// #import lighting/ibl
// #import core/octahedral

const BUCKET_RESOLUTION: u32 = 4u;
const BUCKET_COUNT: u32 = BUCKET_RESOLUTION * BUCKET_RESOLUTION;
const SAMPLE_COUNT: u32 = 64u;
const PROBE_SAMPLE_MIP: f32 = 2.0;

@group(0) @binding(0) var env_src: texture_cube<f32>;
@group(0) @binding(1) var env_samp: sampler;
@group(0) @binding(2) var<storage, read_write> probe: array<vec4f>;

var<workgroup> wg_l0: array<vec3f, 64>;
var<workgroup> wg_l1x: array<vec3f, 64>;
var<workgroup> wg_l1y: array<vec3f, 64>;
var<workgroup> wg_l1z: array<vec3f, 64>;

// 以 n 为极轴的半球均匀采样（对立体角密度 1/(2π)）：cosθ 均匀、φ 均匀。
fn uniform_hemisphere(xi: vec2f, n: vec3f) -> vec3f {
    let cos_theta = xi.x;
    let sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));
    let phi = 2.0 * PI * xi.y;
    let local = vec3f(sin_theta * cos(phi), sin_theta * sin(phi), cos_theta);
    return normalize(tangent_frame(n) * local);
}

@compute @workgroup_size(64)
fn cs_main(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let bucket = wid.x;
    if (bucket >= BUCKET_COUNT) {
        return;
    }
    let tid = lid.x;
    let center = bucket_index_to_direction(bucket, BUCKET_RESOLUTION);
    // 分层中点：ξ.x = (i+0.5)/N，使均匀 cosθ 的样本均值精确落于 1/2。
    let xi = vec2f((f32(tid) + 0.5) / f32(SAMPLE_COUNT), radical_inverse_vdc(tid));
    let dir = uniform_hemisphere(xi, center);
    let radiance = textureSampleLevel(env_src, env_samp, dir, PROBE_SAMPLE_MIP).rgb;

    wg_l0[tid] = radiance;
    wg_l1x[tid] = radiance * dir.x;
    wg_l1y[tid] = radiance * dir.y;
    wg_l1z[tid] = radiance * dir.z;
    workgroupBarrier();

    for (var stride = 32u; stride > 0u; stride = stride >> 1u) {
        if (tid < stride) {
            wg_l0[tid] += wg_l0[tid + stride];
            wg_l1x[tid] += wg_l1x[tid + stride];
            wg_l1y[tid] += wg_l1y[tid + stride];
            wg_l1z[tid] += wg_l1z[tid + stride];
        }
        workgroupBarrier();
    }

    if (tid == 0u) {
        // 反权重 × 余弦卷积 × 基函数常数（复用 `core/math.wgsl` 的 SH_Y00 / SH_Y1）。
        let integration = TWO_PI / f32(SAMPLE_COUNT);
        let weight0 = integration * PI * SH_Y00 * SH_Y00;
        let weight1 = integration * (TWO_PI / 3.0) * SH_Y1 * SH_Y1;
        let base = bucket * 4u;
        probe[base + 0u] = vec4f(wg_l0[0] * weight0, 0.0);
        probe[base + 1u] = vec4f(wg_l1x[0] * weight1, 0.0);
        probe[base + 2u] = vec4f(wg_l1y[0] * weight1, 0.0);
        probe[base + 3u] = vec4f(wg_l1z[0] * weight1, 0.0);
    }
}
