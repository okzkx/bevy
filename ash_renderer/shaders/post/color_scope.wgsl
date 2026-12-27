// 颜色校验采样：把 tonemap 链的三个位置打成直方图，写进 bins SSBO。
//
//   A 域 = present 采样到的原始 HDR（未加 Bloom、未乘曝光）
//   B 域 = 曲线输入色（tonemap_shared 的 tonemap_input_color，与 present 同式）
//   C 域 = tonemap 写进 LDR SRGB 的值（硬件采样自动解码回线性；本 shader 编码到 sRGB 轴）
//
// 录制点在 tonemap 出场屏障之后、SMAA edge 之前；`frame.mode != 0` 或
// `BloomSettings::tonemap == false` 时宿主整段跳过（present 直出 HDR，没有 C 域）。
//
// bins 布局（u32，宿主侧常量镜像见 `ash_render_base::post::config::color_scope`）：
//   [0..16)      头：magic / stride / 宽 / 高 / 帧号 / 曝光状态 4×f32 / 保留 7（本 shader 写）
//   [16..1045)   A：luma 256 + RGB 3×256 + 计数 5（样本 / 低于轴 / 高于轴 / ≤0 / ≥1）
//   [1045..2074) B：同 A
//   [2074..3103) C：luma 256 + RGB parade 3×256 + 计数 5
//   [3103..7199) C 色度：CbCr 64×64（行 = Cr，列 = Cb，均映射到 0..1）
//
// 轴：A/B 是绝对 log2（−16…+8 EV，每 bin 0.09375 EV）；C 是 sRGB 编码后的 0…1
// （每 bin 1/256）。A/B 的 RGB 通道共用同一 log2 轴；越轴通道不落 bin，只靠
// luma 的三个计数（低于/高于/零）暴露。
// #import core/color_space
// #import post/tonemap_shared

@group(0) @binding(0) var hdr_tex: texture_2d<f32>;
@group(0) @binding(1) var blit_sampler: sampler;
@group(0) @binding(2) var bloom_tex: texture_2d<f32>;
@group(0) @binding(3) var bloom_sampler: sampler;
@group(0) @binding(4) var<uniform> bloom_params: BloomParams;
@group(0) @binding(5) var<storage, read> exposure_state: array<vec4f>;
@group(0) @binding(6) var ldr_tex: texture_2d<f32>;
@group(0) @binding(7) var<storage, read_write> bins: array<atomic<u32>>;

// 宿主每帧压入的采样帧号、校色 EV 与线性白平衡增益（与 present 同源；关校色时 EV=0、wb=1）。
// naga 要求整个推入常量区只有一个 `var<immediate>`，所以打包成结构体；
// `immediate` 是 WGSL 新语法（同一管线布局里的 push constant）。
struct ColorScopePush {
    frame_index: u32,
    ev_log2: f32,
    wb_r: f32,
    wb_g: f32,
    wb_b: f32,
};
var<immediate> push: ColorScopePush;

// 与宿主侧 COLOR_SCOPE_* 常量一一对应（layout_contract 测试会核对总长）
const STRIDE: u32 = 4u;
const HEADER_U32: u32 = 16u;
const DOMAIN_U32: u32 = 1029u;
const COUNT_OFFSET: u32 = 1024u;
// 域内布局：luma 256 bin，随后 R/G/B 各 256 bin（parade 与 luma 不共用 256 窗口）
const CHANNEL_STRIDE: u32 = 256u;

// 每工作组的在界样本数先在本组共享内存累加，组末由 0 号线程一次性写进三域 CNT_SAMPLES，
// 避免全屏线程直接竞争同一全局原子地址造成串行热点。
var<workgroup> wg_samples: atomic<u32>;

// bins 头 magic：宿主侧 COLOR_SCOPE_MAGIC 的镜像（字节 "CSCP" 的小端 u32）
const MAGIC: u32 = 0x50435343u;

const BASE_A: u32 = HEADER_U32;
const BASE_B: u32 = BASE_A + DOMAIN_U32;
const BASE_C: u32 = BASE_B + DOMAIN_U32;
const BASE_CBCR: u32 = BASE_C + DOMAIN_U32;

// 计数槽（相对域起点）
const CNT_SAMPLES: u32 = 0u;
const CNT_BELOW: u32 = 1u;
const CNT_ABOVE: u32 = 2u;
const CNT_ZERO: u32 = 3u;
const CNT_CLIP: u32 = 4u;

// A/B 轴：−16…+8 EV 共 24 EV 铺 256 bin
const AXIS_MIN_EV: f32 = -16.0;
const AXIS_EV_SPAN: f32 = 24.0;
const BIN_PER_EV: f32 = 256.0 / AXIS_EV_SPAN;

/// 单通道 log2 直方图：越轴/零值按计数记账，不落 bin。
fn add_log2_axis(domain: u32, rgb: vec3f) {
    // RGB parade：三个通道共用绝对 log2 轴
    for (var ch = 0u; ch < 3u; ch = ch + 1u) {
        let v = rgb[ch];
        if (v > 0.0) {
            let ev = log2(v);
            if (ev >= AXIS_MIN_EV && ev < AXIS_MIN_EV + AXIS_EV_SPAN) {
                let bin = u32((ev - AXIS_MIN_EV) * BIN_PER_EV);
                atomicAdd(&bins[domain + (ch + 1u) * CHANNEL_STRIDE + min(bin, 255u)], 1u);
            }
        }
    }
    // luma：先清洗非有限值防止 NaN 穿透比较静默落入 bin 0。
    let luma = luma_rec709(rgb);
    if (!(luma > 0.0)) {
        atomicAdd(&bins[domain + COUNT_OFFSET + CNT_ZERO], 1u);
        return;
    }
    let ev = log2(luma);
    if (ev < AXIS_MIN_EV) {
        atomicAdd(&bins[domain + COUNT_OFFSET + CNT_BELOW], 1u);
        return;
    }
    if (ev >= AXIS_MIN_EV + AXIS_EV_SPAN) {
        atomicAdd(&bins[domain + COUNT_OFFSET + CNT_ABOVE], 1u);
        return;
    }
    let bin = u32((ev - AXIS_MIN_EV) * BIN_PER_EV);
    atomicAdd(&bins[domain + min(bin, 255u)], 1u);
}

/// 单通道 0…1 直方图（C 域：sRGB 编码后的 luma 与 RGB parade）。
fn add_unit_axis(domain: u32, encoded: vec3f) {
    for (var ch = 0u; ch < 3u; ch = ch + 1u) {
        let bin = u32(clamp(encoded[ch], 0.0, 1.0) * 255.999);
        atomicAdd(&bins[domain + (ch + 1u) * CHANNEL_STRIDE + min(bin, 255u)], 1u);
    }
    let luma = luma_rec709(encoded);
    let bin = u32(clamp(luma, 0.0, 1.0) * 255.999);
    atomicAdd(&bins[domain + min(bin, 255u)], 1u);
}

/// C 域色度：编码后 RGB 的 CbCr（BT.709），铺成 64×64（行 Cr、列 Cb）。
fn add_chroma(encoded: vec3f) {
    let y = luma_rec709(encoded);
    let cb = (encoded.z - y) / 1.8556;
    let cr = (encoded.x - y) / 1.5748;
    let ix = u32(clamp(cb + 0.5, 0.0, 0.999999) * 64.0);
    let iy = u32(clamp(cr + 0.5, 0.0, 0.999999) * 64.0);
    atomicAdd(&bins[BASE_CBCR + iy * 64u + ix], 1u);
}

@compute @workgroup_size(8, 8)
fn cs_main(
    @builtin(global_invocation_id) gid: vec3u,
    @builtin(local_invocation_index) local_invocation_index: u32,
) {
    let dims = textureDimensions(hdr_tex);
    // 显式清零工作组共享计数，不依赖驱动默认初始化；随后屏障确保全组线程看到 0 后再累加。
    if (local_invocation_index == 0u) {
        atomicStore(&wg_samples, 0u);
    }
    workgroupBarrier();
    // 头（magic / stride / 尺寸 / 帧号 / 曝光状态快照）：只让 (0,0) 线程写。
    // bins 在显存里（DEVICE_LOCAL），头也由这里写，宿主不再每帧往缓冲里拷 28.8 KB。
    if (all(gid == vec3u(0u, 0u, 0u))) {
        atomicStore(&bins[0], MAGIC);
        atomicStore(&bins[1], STRIDE);
        atomicStore(&bins[2], dims.x);
        atomicStore(&bins[3], dims.y);
        atomicStore(&bins[4], push.frame_index);
        let state = exposure_state[0];
        atomicStore(&bins[5], bitcast<u32>(state.x));
        atomicStore(&bins[6], bitcast<u32>(state.y));
        atomicStore(&bins[7], bitcast<u32>(state.z));
        atomicStore(&bins[8], bitcast<u32>(state.w));
    }
    let coord = gid.xy * STRIDE;
    // 越界线程不能提前 return：组末的 workgroupBarrier 要求整组都到达，
    // 仅由在界线程执行采样，越界线程跳过采样直达屏障。
    if (coord.x < dims.x && coord.y < dims.y) {
        let uv = (vec2f(coord) + vec2f(0.5)) / vec2f(dims);
        // 三域的样本数相同（同一批在界线程），本组先累加，组末一次写回
        atomicAdd(&wg_samples, 1u);

        // A 域：present 采样到的原始 HDR（先清洗 +Inf/NaN 防污染直方图）
        let hdr = sanitize_hdr(textureSampleLevel(hdr_tex, blit_sampler, uv, 0.0).rgb);
        add_log2_axis(BASE_A, hdr);

        // B 域：曲线输入色（与 present 同式，含 Bloom、曝光倍数、EV 与线性白平衡）
        var bloom = vec3f(0.0);
        if (bloom_params.enabled > 0.5) {
            bloom = sanitize_hdr(textureSampleLevel(bloom_tex, bloom_sampler, uv, 0.0).rgb);
        }
        let b_pre_wb = sanitize_hdr(tonemap_input_color(
            hdr,
            bloom,
            bloom_params,
            exposure_scale_of(exposure_state[0]),
            push.ev_log2,
        ));
        let b = sanitize_hdr(b_pre_wb * vec3f(push.wb_r, push.wb_g, push.wb_b));
        add_log2_axis(BASE_B, b);

        // C 域：采样 LDR SRGB 自动解码回线性，再编码到 sRGB 感知轴落 bin
        let c_linear = sanitize_hdr(textureSampleLevel(ldr_tex, blit_sampler, uv, 0.0).rgb);
        if (all(c_linear <= vec3f(0.0))) {
            // 与 A/B 同口径：全零样本只计数、不落 bin，直方图和 + 零 = 样本数才成立
            atomicAdd(&bins[BASE_C + COUNT_OFFSET + CNT_ZERO], 1u);
        } else {
            let c = srgb_encode(c_linear);
            add_unit_axis(BASE_C, c);
            add_chroma(c);
        }
        // 触顶比例：线性值任一通道 ≥ 1 的样本（"零"已在上面单列，不在这里重复记）
        if (any(c_linear >= vec3f(1.0))) {
            atomicAdd(&bins[BASE_C + COUNT_OFFSET + CNT_CLIP], 1u);
        }
    }

    // 组末将工作组累计样本数一次性原子合并回三域（每组仅 3 次全局原子写）。
    workgroupBarrier();
    let lid = local_invocation_index;
    if (lid == 0u) {
        let v = atomicLoad(&wg_samples);
        if (v > 0u) {
            atomicAdd(&bins[BASE_A + COUNT_OFFSET + CNT_SAMPLES], v);
            atomicAdd(&bins[BASE_B + COUNT_OFFSET + CNT_SAMPLES], v);
            atomicAdd(&bins[BASE_C + COUNT_OFFSET + CNT_SAMPLES], v);
        }
    }
}
