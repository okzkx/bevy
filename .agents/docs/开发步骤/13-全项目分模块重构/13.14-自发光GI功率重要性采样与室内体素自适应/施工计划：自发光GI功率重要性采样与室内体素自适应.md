# 施工计划：自发光 GI 功率重要性采样与室内体素自适应

> 所属步骤：[步骤 13：全项目分模块重构](../README.md) ｜ 段入口：[13.14 README](README.md) ｜ 专题总纲：[室内光照修复四段拆解](../施工计划：室内场景光照缺陷修复四段拆解.md)
> 状态：🚧 待合入（`goal/13.14` 施工与三场景回归验收完成，待合入主干）

**一句话说明**：本计划把 SCGI 自发光面积 NEE 从纯均匀三角形索引抽取升级为按发光功率加权的重要性采样（同步修正 MIS 概率密度与纹理均值估算），并扩展 `auto_volume` 根据场景三轴包围盒对紧凑低矮室内自动收缩最细体素粒度，解决无点光源的纯自发光机房主灯板能量被稀释截断、照不亮室内且满地 0.5 m 棋盘格块感的问题，为 `13.15` 室内曝光标定提供准确的物理 HDR 亮度分布；本段不改 SCGI 四层自治架构、不做局部 Light Grid / ReSTIR-GI / APV（外置 `#18`），也不擅自篡改资产或伪造点光源。

---

## 1. 覆盖范围与现役问题实证

覆盖目标：`shaders/common/gi_emissive.wgsl`、`shaders/scene/gi/{emissive_build, estimation}.wgsl`（及新增脏帧 CDF 构建 compute 着色器）、`src/render/passes/gi/{resources/table_schema.rs, resources/table.rs, resources/pipelines.rs, passes/emissive.rs, passes/scheduler.rs, config/volume.rs, config/volume_tests.rs, gi_gpu.rs}`、`src/driver/render_loop/prepare/gi.rs`。

### 1.1 自发光面积采样功率严重失衡与 Clamp 截断（属实）
- **资产与实机证据（2026-12-16）**：
  - `zero_day/zero_day_measure_one.glb` 无 `KHR_lights_punctual` 光源（`light_stats.active = 0`），室内照明完全依赖 14 种自发光材质（原始 `10,063` 条三角形，面积 `< 1e-6 m²` 剔除 `4,038` 条后余 `6,025` 条，总面积 `7.221 m²`）；
  - 7 块巨型主照明灯板与灯塔（`side - blue three` 8 tris / `2.991 m²`、`side - white three` 78 tris / `2.268 m²`、`LIGHTTOWER` 120 tris / `0.867 m²`）占全场景 **84.8% 发光面积**，却仅占 **~3.4% 三角形数**；而细碎装饰灯 `accent-bigger_c4d` 仅占 `0.167 m²`（2.3%），却占 **7,718 条三角形（76.7%）**；
  - 当前 `gi_stats.estimation.variance_mean = 61.81`。
- **源码定位**：
  - `shaders/scene/gi/estimation.wgsl:520-530` 使用纯均匀下标抽取 `pick = min(u32(primary.x * f32(emissive_count)), emissive_count - 1u)`；大灯板单条三角形抽中概率低至 `~0.13%`（`2 spp` + `stride = 3` 下平均上千帧抽中一次）；一旦抽中，其权重 `f32(emissive_count) * record.p0.w` 乘以物理辐亮度与几何项轻松破百万，立刻撞破 `EMISSIVE_NEE_MAX_CONTRIB = 15000.0` 被截断掉 **>98% 的 NEE 有效能量**；
  - `shaders/scene/gi/emissive_build.wgsl:80-87` 仅采样重心单点 `uv = (uv0 + uv1 + uv2) / 3.0`（固定 mip 1）代表整条三角形发光颜色与亮度，对于带局部亮条/图案的大面片贴图易失真或误剔除。

### 1.2 SCGI 体素粒度未对紧凑低矮室内自适应收缩（属实）
- **资产与实机证据**：`zero_day_measure_one.glb` 房间外壳 `BASE_ROOM` 净高仅 **`2.0 m`**（`y ∈ [-1.0, +1.0]`，全场景 AABB 高度 `3.43 m`，宽度 `7.24 m`，长度 `76.8 m`）；
- **源码定位**：
  - `src/render/passes/gi/config/volume.rs:46-53` 默认 `voxel_min = 0.5 m`、`res = 32`、`cascades = 4`；
  - `volume.rs:117-129` 的 `auto_config_for_diagonal(base, scene_diag)` 与 `gi_gpu.rs:128-138`、`driver/render_loop/prepare/gi.rs:28,52-58` 仅传入对角线标量 `scene_diag` 并只检查 `desired.cascades == self.tables.config().cascades`，不会对低矮紧凑室内缩小 `voxel_min`；
  - 实机 `10_gi_irradiance.png`（`view = 10`）显示地板与墙面布满明显的 `0.5 m` 棋盘格块感，右侧大型圆柱中段出现局部黑格。

---

## 2. 目标改动方案与数据/契约设计

### 2.1 自发光功率重要性采样（脏帧构建，稳态零耗时）
1. **功率记录与多点贴图估算（`emissive_build.wgsl`）**：
   - 保留 `EmissiveTriangle` 64 B 结构不变，利用空闲槽位 `emissive.w` 存入该三角形发光功率 $\Phi_i = \text{area}_i \cdot \max(\text{luma}(L_{e,i}), 10^{-4})$（或独立写入 `emissive_cdf` 初值缓冲）；
   - 对带 `tex_emissive` 的三角形，改采重心 + 3 个顶点内缩点（共 4 点均值，或按 UV 面积派生适配 mip 级）估算平均发光色，消除单点重心踩黑导致的误剔除。
2. **功率前缀和 CDF 构建（依 D3 拍板）**：
   - 在 `SurfaceCacheTable`（`passes/gi/resources/table.rs`）新增常驻显存缓冲 `emissive_cdf: ResidentBuffer`（`GI_EMISSIVE_CAPACITY × 4 B = 512 KiB`，`BufferRole::DeviceStorage`，连同总功率 `total_flux` 与 block-sum 暂存），挂入 `GI_SET_DESC` 新绑定槽位（如 `b20`）；
   - 紧接 `emissive_build` 之后（**同样仅在场景/材质脏帧运行，稳态移动零 dispatch**）执行两级 GPU 并行前缀和（workgroup 内 Blelloch scan + 单 workgroup 扫 block sums + 回加，131,072 条仅需 256 个 512-thread 组，< 0.05 ms）产出单调递增前缀和 `emissive_cdf[0..emissive_count)` 与总功率 `total_flux`（落 `dispatch_args` 空闲位或 `emissive_cdf` 末尾槽）。
3. **无偏功率采样与 MIS 对齐（`estimation.wgsl`）**：
   - **NEE 路**：在 `[0, total_flux)` 上取均匀随机数 `target = primary.x * total_flux`，在 `emissive_cdf[0..emissive_count)` 上二分查找命中索引 `pick`（`6,025` 条仅 13 次访存，`131,072` 条仅 17 次）；
   - 单条三角形选取概率 $p_{\text{tri}}(i) = \Phi_i / \Phi_{\text{total}}$，故立体角概率密度：
     $$\text{pdf}_{\text{nee}} = p_{\text{tri}}(i) \cdot \frac{\max(d^2, d_{\min}^2)}{A_i \cdot \cos\theta_{\text{tri}}}$$
   - 无偏 NEE 贡献权重从 `emissive_count * area` 变为 `area / p_tri = total_flux / luma(L_e)`：对任何面积与亮度的发光三角形，权重与 `L_e` 相乘后都自动抵消为近似常量 `total_flux · color_norm`，不再因大面积三角形乘以 `6025` 触发 `EMISSIVE_NEE_MAX_CONTRIB` 截断；
   - **直中 BSDF 路（`hit_radiance`）**：同步把第 237–238 行计算 `pdf_nee` 的公式从 `1 / (emissive_count * tri_area)` 改为同源功率概率密度 `flux_hit / (total_flux * tri_area)`，保证 Veach Power Heuristic 严格无偏、不双算也不漏算。

### 2.2 紧凑低矮室内自适应 `voxel_min`
- 将 `driver/render_loop/prepare/gi.rs` 中的 `GiFrameArgs` 扩展为同时携带 `scene_extents: Vec3`（或 `Option<(Vec3, Vec3)>` 场景世界包围盒）；
- 在 `passes/gi/config/volume.rs` 新增（或演进）`auto_config_for_bounds(base: SurfaceCacheConfig, extents: Vec3) -> SurfaceCacheConfig`：
  - 当场景整体对角线或最小/高度轴满足低矮紧凑室内特征（如 `extents.y < 6.0 m` 且 `extents.y > 0.5 m`，具体阈值经 D4 在 `zero_day` / Sponza / Emerald 三场景包围盒实测钉死）时，将 `voxel_min` 收缩至 `0.25 m`（为原 0.5 m 的一半，2 m 净高房间增至 8 个体素高），并根据最大轴/对角线自动选择 `cascades = 5`（最粗级仍覆盖 `0.25 × 32 × 16 = 128 m`，完整包住 76.8 m 走廊）；
  - `GiGpu::maybe_adapt_volume` 比较条件由仅比 `cascades` 扩展为比较 `(desired.cascades, desired.voxel_min.to_bits())`，并继续严格遵守“手动经 BRP/UI 修改规格后自动关闭 `auto_volume`”契约。

---

## 3. 分任务施工拆解

### `13.14.1` 自发光功率记录、多点纹理估算与 GPU 前缀和 CDF 构建
1. 升级 `emissive_build.wgsl`：多点 UV 采样估算平均自发光色，计算并写入每条三角形功率 $\Phi_i$。
2. 在 `passes/gi/resources/{table_schema.rs, table.rs, pipelines.rs}` 与 `passes/gi/passes/emissive.rs` 新增 `emissive_cdf` 缓冲与脏帧两级前缀和 compute pass，同步 `GI_SET_DESC` 与 `misc_table_bytes` 显存账本，跑通 `render/registry/tests.rs`。

### `13.14.2` `estimation.wgsl` 功率重要性采样与 MIS 概率密度修正
1. 在 `estimation.wgsl` 实现 CDF 二分查找抽样，同步修正 NEE 路与 `hit_radiance` 直中路的 `pdf_nee` 公式，保证两边严格同源无偏。
2. 编写 CPU/单测数学验证（模拟 8 条大面积主灯三角形 + 6,000 条微面积装饰三角形），校验功率重要性采样与均匀采样的期望值一致、方差大幅下降、无 Clamp 能量黑洞。

### `13.14.3` 紧凑低矮室内 `voxel_min` 自适应收缩
1. 从主帧循环向 `GiFrameArgs` 与 `GiGpu::maybe_adapt_volume` 透传场景世界三轴尺寸。
2. 实现 `auto_config_for_bounds` 及单元测试（覆盖 Sponza、Emerald Square、`zero_day` 与极小测试体，确认 Sponza/Emerald 规格不变、`zero_day` 自动切至 `0.25 m / 5 级`）。

### `13.14.4` 三场景画质、方差、显存与帧耗时回归验收
1. 在 `zero_day` 采集改造前后 `frame_dump`、`view = 10`（GI 辐照度）对比图与 `gi_stats`（`variance_mean`、`gi_ms`、`memory.total_bytes`、`emissive_build` 静态帧跳过数）。
2. 在 Sponza（0 自发光）、Emerald Square 与 `zero_day` 跑齐 `cargo test`、`cargo clippy --all-targets -- -D warnings`、93 BRP 与 Validation + SyncVal。

---

## 4. 判定线草案

1. `zero_day` 主灯板点亮实证：在 `13.12`+`13.13` 堵住太阳漏光与蓝天穿透后，室内白/蓝主灯板在邻近墙面与地板产生清晰、柔和、色温正确的间接漫反射照明，不再仅剩前景局部红晕；`gi_stats.estimation.variance_mean` 较改前基线明显下降。
2. 能量守恒单测：大三角形与数千微三角形混合场景的功率重要性采样 PDF 归一误差 `< 1e-5`，大三角形 NEE 贡献不再被 `EMISSIVE_NEE_MAX_CONTRIB` 截断丢失。
3. 细体素画质与成本：`zero_day` 自动启用 `voxel_min = 0.25 m` 后，`view = 10` 棋盘格块感与右侧圆柱黑格显著收敛；静态收敛门控（11.8）与脏帧自发光构建正常生效，稳态移动零 `emissive_cdf` 耗时。
4. 零回归：Sponza（0 自发光）与 Emerald Square 保持原体积规格、零画面回退；`cargo test`/`clippy`/93 BRP/Validation + SyncVal 全部零报错。

---

## 5. 边界（本段明确不做）

- 不改 SCGI 四层目录架构、patch 池容量（`65536`）或 1/4 屏幕 gather/upsample 主链路。
- 不做空间光树（Light Tree）、屏幕局部光栅或 ReSTIR-GI。
- 不做离线光照探针 APV（外置 `#18`）或屏幕空间全局光照 SSGI（外置 `#19`）。
- 不修改 `zero_day_measure_one.glb` 资产文件，也不为场景硬塞资产原本不存在的 `PointLight`/`SpotLight`。

---

## 6. 待拍板点

- **D3**：自发光功率重要性采样数据结构——GPU 两级前缀和 CDF + 二分查找 vs CPU 回读建 Alias Table。默认倾向 GPU 前缀和 CDF（完全留在 `DEVICE_LOCAL` 显存内，零 CPU 同步停顿，与现有全 GPU `emissive_build` 架构一致）。
- **D4**：紧凑低矮室内自动收缩 `voxel_min` 的判定阈值与档位（如 `extents.y < 6.0 m → 0.25 m`），施工时用 Sponza、Emerald Square、`zero_day` 真实包围盒边界检验确认不误触发户外/大厅场景。

---

## 7. 风险与回退

- **风险 1**：GPU 两级前缀和若存在跨 workgroup 同步遗漏或 `emissive_count == 0` 除零（`total_flux == 0`），会导致 `estimation.wgsl` 出现 NaN 污染整个 patch 池并炸毁自动曝光。
  - **应对**：严格插入 `Handoff::ComputeReadWrite` 屏障；`emissive_count == 0u || !(total_flux > 1e-6)` 时直接跳过 NEE 与 MIS 分母；用 Sponza（0 自发光）+ `zero_day`（6,025 自发光）双场景 + SyncVal 验证。
- **风险 2**：`voxel_min` 减半且 `cascades` 增至 5 级时，`cell_bytes` 按 `cascades / 4` 增加约 `25%`（`+4 MiB`），且相同场景范围活跃 patch 数上升，需确认不触顶 65,536 池容量与 `262,144` 射线预算。
  - **应对**：实测 `zero_day` 在 `0.25 m / 5 级` 下的 `pool.active`、`pool.watermark`、`counters.failed` 与 `gi_ms`；若池水位过高则调保守 `cascades` 或 `voxel_min = 0.30 m`。
- **回退**：自发光功率采样（`13.14.1`～`13.14.2`）与室内体素自适应（`13.14.3`）分笔独立提交，可各自独立回退。

---

## 8. 参考材料

- [室内光照修复总计划](../施工计划：室内场景光照缺陷修复四段拆解.md)
- [12.3 SCGI 全量优化](../../12-架构解耦与体验性能优化/12.3-SCGI全量优化/README.md)
- [11.8 SCGI 静态收敛跳过](../../11-代码学习和结构优化/11.8-SCGI静态收敛跳过/README.md)
- [AI 代码生成规范](../../../../rules/代码生成规范.md)
