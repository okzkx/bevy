# SCGI 专题

这套笔记讲的是**本工程（`ash_renderer`）里 SCGI 的实现**，目标不是把光照理论讲全，而是让你拿到源码后知道每一段在做什么、为什么这样拆、读的顺序怎么走。SCGI（Surface Cache Global Illumination，表面缓存全局光照）指把间接光照算一次、存在世界空间的缓存里，屏幕这边每帧只读缓存、不重算。

读这套笔记最省力的方式：先读 [01-全景与数据流](01-全景与数据流.md) 把一帧的数据流建立起来，再按 02→06 顺着数据产生的方向走（先有格子，才有 patch；先有 patch，才有辐照度；最后才是屏幕怎么消费）。

## 一条核心不变式

**SCGI 的所有状态都以世界空间为准，屏幕只是每帧临时读一眼的消费者。** 相机移动不改变缓存内容，只改变"从缓存里读哪些格"。记住这一条，后面所有看起来绕的滚动、环形分配、上一帧复读，都是这句的直接推论。

## 阅读路径

| 顺序 | 笔记 | 读完能回答 |
|---|---|---|
| 1 | [01-全景与数据流](01-全景与数据流.md) | SCGI 一帧有哪几个 pass、顺序为什么是这个、三层数据分别住在哪、两个开关各管什么 |
| 2 | [02-Volume与cell格子系统](02-Volume与cell格子系统.md) | 级联/体素/16 桶怎么摆、世界坐标怎么落成 cell 下标、"相机移动只释放边界槽位"为什么成立 |
| 3 | [03-patch池与生命周期](03-patch池与生命周期.md) | patch 是什么身份、双向表怎么判活、环形池怎么分配回收、滚动/淘汰/整理各做什么 |
| 4 | [04-辐照度估计](04-辐照度估计.md) | 一个 patch 的辐照度怎么用半球射线算出来、三种直接光怎么进、SH-L1 怎么折、预算怎么分 |
| 5 | [05-屏幕消费链](05-屏幕消费链.md) | 缓存怎么变成屏幕上的 `scgi_irradiance`：查表、空间/时域滤波、去噪、上采样、注入 |
| 6 | [06-调试视图与质量档](06-调试视图与质量档.md) | 17 个调试视图各看什么、计数器怎么读、四档画质改哪些参数 |

## 源码地图

按数据产生的方向列，编号与上面的笔记对应。路径都相对 `ash_renderer/`。

| 层 | 文件 | 作用 |
|---|---|---|
| 宿主 | `src/render/passes/gi/mod.rs` | 画质档、`GiSettings`、pass 录制顺序、UBO 打包 |
| 宿主 | `src/render/passes/gi/volume.rs` | 级联/体素代数、`cell_index` 打包、`SurfaceCacheConfig` |
| 宿主 | `src/render/passes/gi/allocation.rs` | 滚动/淘汰/整理/patch_alloc 的录制 |
| 宿主 | `src/render/passes/gi/estimation.rs` | 估计、光源采样、自发光、bounce 分配的录制 |
| 宿主 | `src/render/passes/gi/filtering.rs` | 空间/时域滤波、去噪、上采样录制 |
| 宿主 | `src/render/passes/gi/screen_gather.rs` | 1/4 查表的录制 |
| 宿主 | `src/render/passes/gi/view.rs` | 调试视图的覆盖图/方片录制 |
| 常驻表 | `src/render/resident/tables/surface_cache.rs` | 所有 GPU 表、描述符集 `gi`、GI UBO 布局 |
| 着色器 | `shaders/common/gi_cell.wgsl` | cell/patch 下标代数、心跳年龄、调试配色 |
| 着色器 | `shaders/common/gi_sampling.wgsl` | 半球样本生成、R2 低差异序列 |
| 着色器 | `shaders/common/gi_lookup.wgsl` | 1/4 块内样本偏移、几何相似度权重 |
| 着色器 | `shaders/common/gi_ring.wgsl` | 环形池 append |
| 着色器 | `shaders/common/gi_compression.wgsl` | L1 压缩/解压 |
| 着色器 | `shaders/common/gi_bounce.wgsl` | 多跳 hits 记录 |
| 着色器 | `shaders/scene/gi/*.wgsl` | 各 pass 主体（14 个） |

## 和已有笔记的关系

- Unity 侧的算法与数据流看 [Unity SCGI 实现](../光照与材质/Unity%20SCGI%20实现.md) 和 [Unity SCGI 调研](../光照与材质/Unity%20SCGI%20调研.md)。本专题只讲本工程，遇到"这里为什么和 Unity 不一样"时回这两篇对照。
- 注入屏幕那一端的语义（IBL 与 SCGI 谁替换谁）在 [SCGI 的间接光注入端](../光照与材质/SCGI间接光注入端.md) 已有完整推导，本专题的 [05](05-屏幕消费链.md) 只讲链路，不重复结论。
- 逐段的施工记录（含调参过程、验收读数）在 `../../开发步骤/9-表面缓存全局光照/` 下的 `9.5-patch池与分配回收/`、`9.6-irradiance更新/`、`9.7-屏幕gather与注入/`、`9.10-SCGI与Unity7对照审计/`。本专题是"读代码用的地图"，施工记录是"当时怎么做的账"，两者互补，不互相替代。
