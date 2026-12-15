// 自发光三角形表跨端契约：生产者 `emissive_build.wgsl`（事件驱动、三角形并行），
// 消费者 `estimation.wgsl`（面积采样）。Rust 镜像见 `passes/gi/resources/table_schema.rs`。

// 一条自发光三角形（64B）。
struct EmissiveTriangle {
    // xyz = 世界空间第一个顶点；w = 三角形面积（平方米）。
    p0: vec4f,
    // xyz = v1 - v0。
    e1: vec4f,
    // xyz = v2 - v0。
    e2: vec4f,
    // rgb = 物理域自发光辐亮度（与主合成 pass 曝光域对齐）；w 保留。
    emissive: vec4f,
}

// 表容量（131,072 条 = 8 MiB VRAM；超限截断并在 dispatch_args[13] 记实溢出条数）。
const GI_EMISSIVE_CAPACITY: u32 = 131072u;
// 分块表上限（每块 64 个三角形，131,072 块覆盖 838 万自发光三角形）。
const GI_EMISSIVE_CHUNK_CAPACITY: u32 = 131072u;
const GI_EMISSIVE_CHUNK_TRIS: u32 = 64u;
