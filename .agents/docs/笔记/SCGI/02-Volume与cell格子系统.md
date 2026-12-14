# 02 Volume 与 cell 格子系统（SCGI v2）

世界空间缓存按**同心嵌套级联（Clipmap Volume）+ 16 方向桶**组织，把任意世界位置与表面法线唯一映射为一个整数 `cell_id`。

## 一、级联规格与户外自适应扩展（D4）

- 基础参数由 `SurfaceCacheConfig`（`config/volume.rs`）定义：默认 `res = 32`、`voxel_min = 0.5 m`、`capacity = 65,536`、`buckets = 16`。
- 第 `c` 级体素边长 `voxel(c) = voxel_min × 2^c`，单级覆盖跨度 `res × voxel(c)`：
  - **室内/常规场景（如 Sponza，包围盒对角线 ~34 m）**：保持 **4 级联**（`0.5 / 1 / 2 / 4 m`，总跨度 **128 m**，cell 总数 `4 × 32³ × 16 = 2,097,152`）。
  - **户外大场景（如 Emerald Square，对角线 344.6 m）**：当 `auto_volume = true` 且场景加载就绪后，`GiGpu::maybe_adapt_volume` 按对角线自动扩展至 **5 级（256 m）或 6 级（512 m）**（Emerald 实测自动切 6 级联、`cell_patch` 双表各 12 MiB），整片街区覆盖率达 99.9%～100%，彻底消除远景退化回泛灰 IBL 的现象；用户手动在关态修改 `size`/`cascades` 时自动关闭 `auto_volume`。

## 二、16 八面体正交旋转桶与体素偏置（防 Z-Fighting 与轴向翻桶）

- **正交旋转八面体映射（9.10 C11）**：旧映射的 4×4 八面体接缝恰好落在 `±X / ±Y / ±Z` 六大主轴上，微小的深度差分法线扰动（±1°）就会让整片水平地板或正交墙面在 4 个方向桶间剧烈翻跳。SCGI v2 在 `shaders/common/octahedral.wgsl` 与 `render/passes/ibl/octahedral.rs` 两侧同步引入精确正交旋转矩阵 `oct_rotate` / `oct_unrotate`（绕 X/Y 轴各旋固定角度避开主轴与对角缝），六轴经 ±3° 微扰实测 **0 翻桶**。
- **沿法线体素偏置**：求格坐标前对表面位置施加 `p + n × (voxel × VOXEL_WARP_SCALE)`（`VOXEL_WARP_SCALE = 0.1`），把薄墙正反两面错开至不同体素，防止双面贴合处的格位 Z-fighting。
- **统一深度边缘阈值与法线兜底**：深度差分平面法线统一使用相对边缘阈值 `DEPTH_EDGE_RELATIVE = 0.015`，遇深度不连续边（树冠/窗框/台阶）自动退回 G-buffer 着色法线，避免错误侧向法线落入错误方向桶。

## 三、2 体素对齐环形滚动、级联回退与外缘淡出

1. **2 体素对齐滚动（`scrolling.wgsl`）**：每级联原点按 `2 × voxel(c)` 步长量化（`cascade_offsets` 存环绕偏移），避免相机微小抖动频繁触发整片边界清空；仅释放 unwrapped 坐标越出新包围盒的边界切片，已覆盖的室内/街区缓存随相机平移 100% 复用。
2. **向上级联回退与 IGN 窄带抖动**：查表（`screen_gather`、`estimation::cache_evaluate`）从目标级联 `c0` 起，若当前槽为空或未估计，自动向上遍历 `c0 + 1 .. cascades - 1` 回退至更粗级联已有估计，消除级联交界空洞；级联切换边界使用 10% 窄带 IGN（Interleaved Gradient Noise）抖动过渡，告别硬切线。
3. **最外层 10% 平滑淡出**：`outer_volume_fade` 在最粗级联外缘 10% 区间内把 `coverage` 从 `1.0` 平滑衰减至 `0.0`，让合成端漫反射与间接高光遮蔽无缝过渡回远场 IBL，彻底消灭体积边界闪白环。
