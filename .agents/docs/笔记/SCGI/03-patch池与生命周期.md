# 03 patch 池与生命周期：一个 patch 怎么出生、怎么被换掉

02 讲的是"格子在哪"，这一篇讲"格子里放的东西怎么进进出出"。SCGI 用的是固定大小的 patch 池，世界上的活跃格子远多于池子容量，所以要有一套分配、回收、整理的机制。读完这篇你能回答：一个 patch 什么时候算活着、池子满了怎么办、相机走远后旧 patch 怎么退场。

## patch 的身份：不是指针，是"哪个格子 + 哪个方向"

一个 patch 不对应一块内存，它是一个**记录**，身份由三样东西确定：**级联、世界体素、方向桶**。这正是 02 里那个 `cell` 下标能编码的全部信息。换句话说，同一个 cell 只可能有一个 patch（如果它活着）。

这个身份设计带来一个直接推论，也是本篇的核心：

> **核心不变式：patch 活着 ⟺ 两张表互相指着对方。** 即 `cell_patch[cell] == patch_id` 且 `patch_cell[patch_id] == cell`，两条同时成立才算活。

为什么非要两张表、还要双向校验？因为分配和回收不是原子的。如果只看一张表，回收了一半（清了一张、还没来得及清另一张）的中间态会被误判成"活的"，下一帧就拿着一个指向已回收 slot 的 patch 去做射线估计。双向表让这种半死状态立刻暴露成"单边"，从而被安全跳过。

两张表定义在 `surface_cache.rs` 的 `gi` 描述符集里：

| binding | 表 | 长度 | 内容 |
|---|---|---|---|
| b0 | `cell_patch` | cell 总数 | 每个 cell → patch 号（`INVALID_PATCH = 0xFFFFFFFF` = 空） |
| b6 | `patch_cell` | 池容量 | 每个 patch slot → cell 号（反向） |

## 环形分配器：只增不减的游标，空洞靠整理清

池子是个**环形缓冲**。`gi_ring.wgsl` 里的 `ring_append` 用一次原子操作在计数上取号：

```text
slot = (start + count) % capacity
```

- `start` 是环形的起点，`count` 是当前已用数量；
- 取号用 CAS 增加 `count`，天然支持多个线程并发抢号，不会撞到同一个 slot。

关键在于**`count` 只增不减**。回收时不把 `count` 减回去，否则并发下"减多少、减哪几个"根本没法无锁协调。那回收的空间怎么办？留给**整理（defrag）**去补。整理把活着的 patch 往前挪，挪完把 `count` 一次性收紧，空洞就这么被"挤掉"了。

所以池子的生命周期是两条正交互补的路径：

- **append 路径**：横着往前走，`count` 涨；
- **defrag 路径**：把活着的往回收拾，`count` 落。

池容量必须是 2 的幂（`SurfaceCacheConfig::problems` 会校验），因为环形取模要整除 2³²。

## 一个新 patch 怎么出生：先复读，后新建

`patch_alloc.wgsl` 处理"屏幕上的某个像素命中了一个 cell，要不要给它建 patch"。分两种情况：

- **cell 已经有活 patch**：刷新，不新建。更新几何、刷心跳、把 rank 归 0，**保留原来的辐照度**（不清零，历史继续用）。
- **cell 没有活 patch**：走环形分配拿一个新 slot，写入几何，然后**播种**辐照度。播种值来自"把上一帧的 1/4 屏幕辐照度反投影到这个点"，反投影不到（屏幕外、深度对不上）就退到 IBL 基线。

"刷新不清零辐照度"是省算力的关键：一个已被反复看到的格子，每帧只需刷新心跳和几何，辐照度靠后续估计慢慢收敛，不用每次从头爬。

## rank：屏幕来的和反弹出来的分开管

每个 patch 有个 `rank` 字段：

- **rank 0**：屏幕播种的（这一帧屏幕上看得到它）；
- **rank 1**：bounce 出来的（屏幕看不到，是某个命中点为了让多跳有光而申请的）。

分开记的意义在淘汰时体现（见下）。rank 存在 `patch_statistics` 的 `state` 低 8 位里，`estimation.wgsl` 在被多跳查到时会把 rank 1 的心跳刷新，避免屏幕外的 patch 集体过期。

## 淘汰：心跳超时的先降级、再移除

每个 patch 有一个心跳帧号 `heartbeat`。淘汰 pass（`eviction.wgsl`）算年龄：

```rust
// gi_cell.wgsl
fn heartbeat_age(frame_index: u32, heartbeat: u32) -> u32 {
    return (frame_index - heartbeat) & 0xFFFFu;  // 16 位回绕
}
```

16 位掩码是必须的：帧号是 32 位会溢出，直接相减跑到约 18 分钟处会把全场同时判成超龄。取 16 位模距离就永远不会出现这个断层。

年龄超过 `EVICT_AGE = 240` 帧（60 fps 下 4 秒）就回收。但**不是直接删**，而是分级：

- 如果这个 patch 是 rank 0，且开着手多跳（`multi_bounce`），**先降级成 rank 1**——它可能还在为别的点的多跳供光，直接删会让那些点能量掉到 0 再重新爬；
- 否则（已经是 rank 1，或没开多跳）才真正清掉双向表。

这条"先降级再移除"的规则是补过一个真实 bug 的产物：屏幕外的 rank 1 patch 曾经每 240 帧被集体回收、能量从 0 重爬，画面能看到周期性发暗。

## 滚动：相机走远只释放出界槽位

`scrolling.wgsl` 处理相机移动。如 02 所证，`offset` 变化只让"槽位坐标"平移，不改存储地址。它做的事是：当某级 `offset` 变了，扫一遍这一级，把**跑出 [0,res) 的槽位**清掉（写 `INVALID_PATCH`），界内的不动。这就是"相机移动不改变缓存内容"落到代码的样子。

## 整理：把活着的往前挤，补上空洞

`defrag.wgsl` 每帧跑 `defrag_waves` 波，每波 512 条、256 线程。它读旧的双向表、把活着的 patch 往低地址方向重排，写到一张新表里（flip-flop 双表交替），最后收紧 `count`。整理是唯一会真正"移动" patch 位置的操作；因为双向表一起翻，移动过程中身份仍然自洽。

## 仲裁：同一帧不让两个 pass 抢建同一个 cell

`patch_alloc` 和 `bounce_alloc` 都会申请 patch，可能都想为同一个 cell 建。工程用 `cell_marks`（b1）做仲裁：一个原子 epoch，值取 `frame·2+1`，两个 pass 共享。谁先在自己的 epoch 上把标记立起来，谁就拿到这个 cell 的建造权，另一方看到标记已被立就跳过。这把"同帧重复建"的可能性消掉。

## 常驻表怎么组织（读 `surface_cache.rs`）

把所有表按尺寸和角色摆在一起。核心公式是 `patch_table_bytes`：

```rust
// surface_cache.rs
const fn patch_table_bytes(capacity: u64) -> u64 {
    capacity * (PATCH_GEOMETRY_SIZE + PATCH_IRRADIANCE_SIZE * 4 + PATCH_STATISTICS_SIZE + 4)
}
```

拆开每类记录：

| 记录 | 大小 | 说明 |
|---|---|---|
| 几何 `PATCH_GEOMETRY_SIZE` | 32B | 位置 vec4 + 法线 vec4 |
| 辐照度 `PATCH_IRRADIANCE_SIZE` | 64B | **四份**：irradiance0/1（双缓冲）+ filtered0/1（滤波输出） |
| 统计 `PATCH_STATISTICS_SIZE` | 48B | update_count/variance/rank/heartbeat 等 |
| 反向指针 | 4B | `patch_cell` |

注意"辐照度四份"：老注释里可能写"两份 8 MiB"，那是滤波表加进来之前的旧账；现在的公式用 `PATCH_IRRADIANCE_SIZE * 4`，测试 `patch_memory_includes_both_filter_tables` 断言 `patch_table_bytes(65_536) = 22_282_240`。以公式和测试为准。

GI UBO 是 304 字节，字段分组（`surface_cache.rs` 定义、`mod.rs` 打包）：体积规格（voxel_min/res/cascades/capacity）、`cascade_offsets[8]`、以及 `ring`/`frame`/`estimation`/`estimation_f`/`estimation_l` 几组 `vec4`。往下游读时，pass 里出现的 `gi.frame.y` 是淘汰门限、`gi.ring.z` 是播种位，都能在 UBO 分组里对上。

## 怎么读代码

1. 先读 `surface_cache.rs` 顶部常量与 `GI_SET_DESC`，把 b0/b6/b7/b8/b9 认清。
2. 顺 `GiFrameDraw::record`（`mod.rs`）读 ④.5 段四步：`scrolling → eviction → defrag → alloc`。
3. 对着 `scrolling.wgsl` 看滚动释放，对着 `eviction.wgsl` 看心跳降级，对着 `defrag.wgsl` 看整理。
4. `patch_alloc.wgsl` 看"刷新 vs 新建 + 播种"，`gi_ring.wgsl` 看取号，`bounce_alloc.wgsl` 看 rank 1 的建造。三处都对照 `cell_marks` 的仲裁。
5. 卡住时回 `volume.rs` 验算一个具体 cell 的三元组（级联、体素、桶）。

## 来源

- 源码：`render/resident/tables/surface_cache.rs`（表与 UBO）、`render/passes/gi/allocation.rs`、`shaders/common/gi_cell.wgsl`、`shaders/common/gi_ring.wgsl`、`shaders/scene/gi/scrolling.wgsl`、`shaders/scene/gi/eviction.wgsl`、`shaders/scene/gi/defrag.wgsl`、`shaders/scene/gi/patch_alloc.wgsl`、`shaders/scene/gi/bounce_alloc.wgsl`。
- 施工记录：`../../开发步骤/9-表面缓存全局光照/9.5-patch池与分配回收/README.md`。
- 相关笔记：[02-Volume与cell格子系统](02-Volume与cell格子系统.md)、[Unity SCGI 实现](../光照与材质/Unity%20SCGI%20实现.md)。
