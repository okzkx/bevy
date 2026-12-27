// patch 级时域后滤波（compute）：把空间滤波输出（b14）与上一帧时域输出（b15）做指数混合，
// 结果仍写 b15。混合权重随 `temporal_smoothing` 在 0.65～0.92 间平滑调节（smoothing == 0 直拷旁路）。
//
// 与 estimation 的 ping-pong 的关系：**两套**。estimation 的帧奇偶决定它写 b3 还是 b4
// （辐照度双份），本文件的 b14/b15 有固定角色（空间输出 / 时域输出），不参与那个奇偶——
// 复用同一索引会读到"上一帧的上一帧"。
//
// 首次出现或屏幕链不连续时直取 A：`b15.l0.w` 与 `b15.l1x.w` 分别存帧号低/高 16 位加 1
//（拼合完整 32-bit 帧戳，分配时清零），仅上一帧的已估计结果可作历史；预热会一次累加多次 update_count，不以 >1 判首帧。
//
// 调度：按紧凑活跃表 `active_patches` 间接派发（长度取 `dispatch_args[3]`）。
//
// 接口：set0 帧 UBO（只用集序占位）；set1 GI 表（b5 统计 / b6 patch→cell / b9 GI UBO /
// b14 空间输出 / b15 时域输出）；push 24B。
// #import core/frame
// #import gi/cell

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<storage, read> cell_patch: array<u32>;
@group(1) @binding(3) var<storage, read> patch_irradiance0: array<PatchIrradiance>;
@group(1) @binding(4) var<storage, read> patch_irradiance1: array<PatchIrradiance>;
@group(1) @binding(5) var<storage, read> patch_statistics: array<PatchStatistics>;
@group(1) @binding(6) var<storage, read> patch_cell: array<u32>;
@group(1) @binding(9) var<uniform> gi: GiUniforms;
@group(1) @binding(14) var<storage, read> filtered_irradiance0: array<PatchIrradiance>;
@group(1) @binding(15) var<storage, read_write> filtered_irradiance1: array<PatchIrradiance>;
@group(1) @binding(18) var<storage, read> active_patches: array<u32>;
@group(1) @binding(19) var<storage, read> dispatch_args: array<u32, 16>;

// push 布局与 `ash_render_features::gi::passes::world_filter::pack_temporal_filter_push` 一一对应。
struct PushTemporalFilter {
    // 0 = 直拷（B = A）；1 = 时域混合。
    enabled: u32,
    // 池容量（防越界）。
    capacity: u32,
    // 帧号（读数与调试用，公式本身不依赖它）。
    frame_index: u32,
    // 0 = 读 b14（空间滤波输出）；1 = 空间滤波已跳过，直读 b3/b4 原始估计。
    read_raw: u32,
    // 平滑度 [0,1]：0 = 直拷，>0 映射至 [0.65, 0.92]。
    smoothing: f32,
    // 对齐填充（保持 24B）。
    pad0: f32,
}
var<immediate> push: PushTemporalFilter;

// 可选世界时域后平滑权重上下限（默认关闭本 pass，启用后提供实质性跨帧稳定窗口 0.65~0.92）。
const TEMPORAL_WEIGHT_MIN: f32 = 0.65;
const TEMPORAL_WEIGHT_MAX: f32 = 0.92;

fn load_source(slot: u32) -> PatchIrradiance {
    if (push.read_raw != 0u) {
        if ((gi.frame.x & 1u) != 0u) {
            return patch_irradiance1[slot];
        }
        return patch_irradiance0[slot];
    }
    return filtered_irradiance0[slot];
}

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let active_count = min(dispatch_args[3], push.capacity);
    if (gid.x >= active_count) {
        return;
    }
    let slot = active_patches[gid.x];
    if (slot >= push.capacity) {
        return;
    }
    let cell = patch_cell[slot];
    if (cell == INVALID_PATCH || cell_patch[cell] != slot) {
        return;
    }
    let source = load_source(slot);
    var out: PatchIrradiance = source;
    let statistics = patch_statistics[slot];
    // l0.w/l1x.w 分别存帧号低/高 16 位加 1，均为精确有限浮点值，不参加系数算术。
    // 首次分配清零、跳过屏幕链则不连续；完整 32-bit 身份避免长暂停后的短帧戳碰撞。
    // update_count 是等效样本更新次数，预热首帧可能已经是 4/8，不能拿 >1 判断历史有效。
    let previous = filtered_irradiance1[slot];
    let expected_frame = push.frame_index - 1u;
    let history_valid = previous.l0.w == f32(expected_frame & 0xFFFFu) + 1.0
        && previous.l1x.w == f32(expected_frame >> 16u) + 1.0;
    if (push.enabled != 0u && push.smoothing > 0.0 && statistics.update_count > 0u && history_valid) {
        let w = clamp(
            mix(TEMPORAL_WEIGHT_MIN, TEMPORAL_WEIGHT_MAX, push.smoothing),
            TEMPORAL_WEIGHT_MIN,
            TEMPORAL_WEIGHT_MAX,
        );
        out.l0 = vec4f(mix(source.l0.xyz, previous.l0.xyz, vec3f(w)), 0.0);
        out.l1x = mix(source.l1x, previous.l1x, vec4f(w));
        out.l1y = mix(source.l1y, previous.l1y, vec4f(w));
        out.l1z = mix(source.l1z, previous.l1z, vec4f(w));
    }
    // 未估计的 IBL 种子不算可用历史；旁路时也记录已估计结果，打开滤波仍能连续。
    out.l0.w = 0.0;
    out.l1x.w = 0.0;
    if (statistics.update_count > 0u) {
        out.l0.w = f32(push.frame_index & 0xFFFFu) + 1.0;
        out.l1x.w = f32(push.frame_index >> 16u) + 1.0;
    }
    filtered_irradiance1[slot] = out;
}
