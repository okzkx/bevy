# 02 Volume 与 cell 格子系统：坐标怎么落成下标

这一篇要解决一个具体问题：给定一个世界坐标，怎么确定它属于哪个 cell、这个 cell 在表里的线性下标是多少？搞懂这条映射，03 的 patch 池才知道"往哪个格子里塞 patch"。

## 起点：几个嵌套的立方

Volume 不是一个立方，是**四个层层嵌套、中心对齐的立方**，叫级联（cascade）。第 `i` 级的体素边长是：

$$
v_i = \text{voxel\_min} \cdot 2^i
$$

默认 `voxel_min = 0.5 m`，所以四级体素分别是 0.5 / 1 / 2 / 4 m。每一级内部是 `res³ = 32³` 个体素。级联越大、体素越粗，覆盖范围越远：

- 第 0 级：32 × 0.5 = 16 m 见方，最细；
- 第 3 级：32 × 4 = 128 m 见方，最粗。

体积整体以相机焦点为中心。`volume.rs` 里的 `size()` 算的就是最粗级的立方外沿：`voxel_min · res · 2^(cascades−1) = 128 m`。

## 先挑级联，再挑体素

同一个世界点，要**从最细级往外找**第一个能容纳它的立方。`resolve_cascade` 就是这么做的：

```rust
// volume.rs
fn is_inside_cascade(center: Vec3, p: Vec3, voxel: f32, res: u32) -> bool {
    let radius = voxel * (res as f32 * 0.5 - 0.5);
    (p - center).length_squared() < radius * radius
}

pub fn resolve_cascade(center, p, voxel_min, res, cascades) -> Option<u32> {
    (0..cascades).find(|&i| is_inside_cascade(center, p, voxel_size(voxel_min, i), res))
}
```

注意用的是**包围球的半径** `voxel·(res/2 − 0.5)`，不是立方半边长。这是有意的：球比立方小，离边缘的点会掉到更粗的级联，避免一个点在两级之间的接缝处来回跳。同一个点永远只会命中一个级联（`find` 取第一个命中）。

## 体素坐标怎么算，又是怎么"对齐到世界"的

选好级联后，把世界点换成该级联的体素坐标（`volume_position`）：

```rust
// volume.rs
pub fn volume_position(p: Vec3, voxel: f32, offset: IVec3, res: i32) -> IVec3 {
    let v = (p / voxel).floor().as_ivec3() - offset + IVec3::splat(res / 2);
    v.clamp(IVec3::ZERO, IVec3::splat(res - 1))
}
```

这里的 `offset` 是这一级的**滚动偏移**（别急，下面解释）。而落到表里时又要用 `offset` 换一次（`volume_to_storage`）：

```rust
pub fn volume_to_storage(pv: IVec3, offset: IVec3, res: i32) -> IVec3 {
    IVec3::new(
        pos_mod(pv.x + offset.x, res),
        pos_mod(pv.y + offset.y, res),
        pos_mod(pv.z + offset.z, res),
    )
}
```

把两式串起来，`offset` 会**正好抵消**：

$$
\text{storage} = \left(\left\lfloor \tfrac{p}{v}\right\rfloor - \text{offset} + \tfrac{res}{2} + \text{offset}\right) \bmod res = \left(\left\lfloor \tfrac{p}{v}\right\rfloor + \tfrac{res}{2}\right) \bmod res
$$

> **这一篇的核心结论：cell 在表里的存储下标只由世界坐标决定，跟相机位置无关。** `offset` 只影响"体素坐标落在 [0,res) 的哪一段"，不影响最终存储地址。

这就是"相机移动不改变缓存内容"在格子层面的体现：相机移动会让 `offset` 变（`cascade_offsets` 重新算），于是某些原来在界内的体素跑到界外，`scrolling` 只把这些**出界槽位释放掉**，界内槽位的位置一动不动。下一篇会看到释放具体怎么做。

`offset` 本身是每级把焦点按整体素量化后的值（`cascade_offsets`）：

```rust
// volume.rs
*slot = (focus / voxel + Vec3::splat(0.5)).floor().as_ivec3();
```

即 `offset_i = floor(focus/v_i + 0.5)`，整体素取整——焦点在体素内部微动时 `offset` 不变，避免每帧都触发滚动。

## 一个立方里的 16 个方向桶

光从哪来，也要记：同一个位置，朝上被照的量和朝下被照的量完全不同。所以每个体素（技术上每个 cell）再按**法线方向**切 16 个桶（`BUCKETS_PER_CELL = 16`，`BUCKET_RESOLUTION = 4`）。

16 = 4×4，是八面体映射（octahedral）的 4×4 格子：把单位球面用八面体投影压平到一个正方形，再切成 4×4。为什么是 16 而不是更多？因为记的是 SH-L1 那种低频的方向分布，16 个格子已经够表达"上亮下暗"这种一阶梯度，再多是浪费。桶号由 `octahedral.wgsl` 给出。

## 打包成线性下标

cell 总数是 `cascades × res³ × 16`。`cell_index` 把它压成一个 32 位整数：

```rust
// volume.rs
pub fn cell_index(cascade: u32, storage: IVec3, bucket: u32, res: u32) -> u32 {
    let plane = (storage.x as u32) * res * res + (storage.y as u32) * res + (storage.z as u32);
    cascade * (res * res * res * BUCKETS_PER_CELL) + BUCKETS_PER_CELL * plane + bucket
}
```

拆开看三段：

- `cascade × (res³ × 16)`：级联占最大的一段；
- `16 × plane`：`plane = x·res² + y·res + z` 是三维体素压成一维；
- `bucket`：最后加上桶号。

反查也有现成函数：`cell_cascade` 和 `cell_storage` 做逆运算。写成公式就是：

$$
\text{cell\_index} = \text{cascade}\cdot(res^3\cdot16) + 16\cdot(x\,res^2 + y\,res + z) + \text{bucket}
$$

`res = 32 / cascades = 4` 时，总 cell 数 `2,097,152` 正好占 `2^21`，每个 cell 在双表里各占 4 字节（`cell_patch` 与 `cell_marks`）。

## 定位一条坐标要走的完整链

把上面几步串成一条链，这是你读 `patch_alloc.wgsl` 和 `estimation.wgsl` 时反复会看到的：

```text
世界点 p
  → resolve_cascade：找第一个包围球含 p 的级联 i（最细优先）
  → voxel = voxel_min · 2^i
  → pv = floor(p / voxel) − offset_i + res/2        （clamp 到 [0,res)）
  → storage = (pv + offset_i) mod res                （offset 抵消，纯世界对齐）
  → cell = cell_index(i, storage, bucket, res)       （bucket 来自法线八面体映射）
```

工程里 `volume.rs` 的 `cell_index`/`volume_position`/`volume_to_storage` 和 `gi_cell.wgsl` 里同名函数是同一套代数，CPU 和 GPU 各写一份、必须一致。改其中任何一个都要同步另一个。

## 怎么读代码

- 先读 `volume.rs` 顶部常量（`BUCKETS_PER_CELL`、`MAX_CASCADES`、`INVALID_PATCH`）和 `SurfaceCacheConfig`。
- 顺着 `resolve_cascade → volume_position → volume_to_storage → cell_index` 读一遍，每步对着公式验算一个具体点（比如 `p = (5.0, 0.0, 0.0)`）。
- 再到 `gi_cell.wgsl` 找 GPU 侧的对应实现，看两边是否一致。
- 最后看 `scrolling.wgsl`：它用 `offset` 的变化算出哪些槽位出界，这是下一篇的入口。

## 在项目里直观看到体素格子

项目里有一个体素格子线框视图，把这些抽象的 cell 网格直接画成世界空间线段，帮助把上面的代数落到“看得见”的网格上：

- **开法**（三选一）：
  - 面板：工具窗「全局光照（IBL / GI）」→「调试视图与缓存维护」→ 勾选「叠画体素线框」；
  - BRP：`gi_set {"enabled":true,"voxel_wire":true}`；
  - 追加开关：`voxel_wire_finest_only`（只画最细级，看 0.5 m 单个体素）、`voxel_wire_shrink`（0～0.5，把每条棱往体素中心收成短线段，密度满格时更容易数格）。
- **看什么**：每级一个颜色（细级青、粗级暖红，见 `cascade_color`），网格随相机滚动但贴住世界——这正是本笔记“存储下标只由世界坐标决定”的可视证据。线段做了深度测试，被场景几何挡住，因此只看见 Volume 内露出的部分。
- **实现**：`shaders/scene/gi/voxel_wire.wgsl`（VS 由 instance/vertex_index 生成棱的两端点，复用 `gi_cell.wgsl` 的 `storage_to_volume`/`volume_world_center`/`voxel_size`）+ `VOXEL_WIRE_PIPELINE`（LINE_LIST + alpha 混合 + 片元人工深度）。与覆盖图/方片调试视图正交，可叠加。

## 来源

- 源码：`ash_renderer/src/render/passes/gi/volume.rs`（`SurfaceCacheConfig`、`resolve_cascade`、`volume_position`、`volume_to_storage`、`cell_index`）、`shaders/common/gi_cell.wgsl`、`shaders/common/octahedral.wgsl`、`shaders/scene/gi/scrolling.wgsl`。
- 施工记录：`../../开发步骤/9-表面缓存全局光照/9.5-patch池与分配回收/patch池与格子系统讲解：法线口径、播种网格与级联排列.md`。
- 相关笔记：[Unity SCGI 实现](../光照与材质/Unity%20SCGI%20实现.md)。
