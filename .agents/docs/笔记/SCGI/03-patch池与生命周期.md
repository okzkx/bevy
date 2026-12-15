# 03 patch 池与生命周期（SCGI v2）

`cell_patch[cell_id] ↔ patch_cell[slot]` 组成双向一致表，保证每个活跃格子最多绑定一个物理槽位；全部池数据常驻 `DEVICE_LOCAL` 显存。

## 一、紧凑活跃表与 3 阶段整理（消空转、消僵尸槽）

```mermaid
flowchart LR
    Scr["scrolling<br/>释放滑出边界的 cell"] --> Ev["eviction<br/>回收心跳超时槽<br/>+ 原子写入 active_patches<br/>+ 填 Indirect dispatch_args"]
    Ev --> D1["defrag phase 0..2<br/>尾部活槽搬迁填空洞<br/>更新 cell_patch/patch_cell"]
    D1 --> Alloc["patch_alloc<br/>1/4 屏播种新槽<br/>反遮挡校验历史种子<br/>追加进 active_patches"]
```

1. **滚动释放（`scrolling.wgsl`）**：仅在某级联偏移发生变化时调度，把滑出新包围盒的 `cell_patch[cell]` 置为 `INVALID_PATCH` 并将对应槽 `patch_cell[slot]` 标空。
2. **心跳回收与活跃表构建（`eviction.wgsl`）**：每帧扫描环形活跃区 `[ring_start, ring_start + ring_count)`，凡 `patch_cell[slot] == INVALID_PATCH` 或 `age > EVICT_AGE`（240 帧，约 4 秒）即回收并解绑；其余存活槽位写入紧凑数组 `active_patches`（b18），同时把 `(active_count + 63) / 64` 写入 `dispatch_args`（b19），供后续 `estimation` 与 `spatial_filter` 执行 `vkCmdDispatchIndirect`。
3. **三阶段无竞争整理（`defrag.wgsl`，闭环 9.10 B6）**：用 3 个阶段（候选收集 → 搬迁与双向表重定向 → ring 边界收口）在每帧有界波数（2～8 波）内把池尾活槽搬迁至池前空洞，彻底消除旧单 pass 并发读写竞态并维持低碎片水位。

## 二、屏幕播种、稳定几何与反遮挡历史种子

- **稳定 `patch_geometry`**：老槽被 `patch_alloc.wgsl` 再次命中时仅刷新 `heartbeat` 与将 rank 提升为 `0`，**不再**每帧随 4×4 块抖动相位覆写 `position/normal`，防止射线起点与法线微抖诱发帧间闪烁。
- **反遮挡历史种子（闭环 10.8 ①/②）**：新槽分配时通过 `gi.prev_view_proj` 重投影到上一帧未被空间模糊的 1/4 历史图（`hist[prev]` + `prev_guide_pos/norm`），必须同时满足：
  1. 历史有效（非首帧/非 resize 后首帧）；
  2. 上一帧 1/4 引导图法线点积 `dot(n, prev_n) ≥ 0.80`；
  3. 切平面距离 `≤ max(voxel * 0.5, 0.25)` 且三维欧氏距离受限；
  4. 覆盖率 `alpha > 0.01` 且数值有限。
  校验通过即解码全彩 RGB L1 写入新槽并赋予低初始计数（加速收敛又不锁死滞后），前景移开露出背景时严格拒止旧前景颜色，彻底消除拖影。
- **确定性 `cell_id` RNG 种子**：所有估计与空间滤波的 R2/蓝噪声序列均绑定稳定 `cell_id`（`low_bias_hash_32(cell)`），而非易变的物理槽位号 `patch_idx`，确保 `defrag` 搬迁槽位后采样序列零跳变。
- **全级联有界二跳分配（`bounce_alloc.wgsl`）**：`rank = 0`（屏幕可见）可申请 `rank = 1`（一跳离屏），`rank = 1` 在 `active < min(capacity / 2, 24576)` 门禁内可申请 `rank = 2`（二跳离屏）；`rank = 2` 禁止再申请且单帧请求封顶 `GI_BOUNCE_REQUEST_FRAME_CAP = 1024`，既避免池自激膨胀，又将多跳命中率推升至 Sponza **95.0%**、Emerald Square **90.6%～92.7%**。
