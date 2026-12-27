// bounce 分配请求的跨端记录定义：生产者为 `scene/gi/estimate/estimation.wgsl`，
// 消费者为同帧末尾的 `scene/gi/cache/bounce_alloc.wgsl`。宿主镜像见
// `ash_render_features::gi::resources::table_schema::GI_BOUNCE_REQUEST_SIZE`（48B）。
// 只放结构定义与常量，不声明任何 @group/@binding。

// 一条 bounce 分配请求（48B）：cell + 命中点位置 + 命中点法线。
struct BounceRequest {
    // x = cell 线性下标；y = 请求目标 rank（仅接受 <= 1）；zw 保留。
    cell: vec4u,
    // xyz = 命中点世界位置（作为新 patch 的位置）。
    position: vec4f,
    // xyz = 命中点法线（作为新 patch 的法线）。
    normal: vec4f,
}

// 每帧请求缓冲容量与单帧有效上限（读写两端及 Rust GI_BOUNCE_REQUEST_CAPACITY 共守同一 1024 口径）。
const GI_BOUNCE_REQUEST_CAPACITY: u32 = 1024u;
// 计数缓冲里的槽位（与 Rust 的 COUNTER_* 常量同值）。
const GI_COUNTER_BOUNCE_REQUESTS: u32 = 11u;
const GI_COUNTER_BOUNCE_HITS: u32 = 8u;
const GI_COUNTER_BOUNCE_MISSES: u32 = 15u;
