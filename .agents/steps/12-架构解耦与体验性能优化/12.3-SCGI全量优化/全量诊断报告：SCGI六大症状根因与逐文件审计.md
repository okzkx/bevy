# 全量诊断报告：SCGI 六大症状根因与逐文件审计

> 2026-12-14 全量只读源码审计产物（基于 `main@c9017b61c`，12.1 / 12.2 已收官，零代码改动）。本报告作为[施工计划：SCGI 全量优化](施工计划：SCGI全量优化.md)的技术诊断底座，集中登记所有源码实证与历史遗留账，避免主施工计划重复展开逐行代码取证。

**一句话说明**：本报告把用户在 `EmeraldSquare_Day.gltf` 场景中暴露的 SCGI 六大问题（约 10 ms 耗时、GPU 满载、推拉旋转闪烁、时序收敛慢、画面粗糙泛灰不真实、代码臃肿难读）逐条追溯到 `ash_renderer` 全部 37 个 SCGI 源码与着色器文件（13 个 Rust / 8,512 行、24 个 WGSL / 3,810 行）的具体根因与行号，为 12.3.0～12.3.8 分段全量重写提供逐项可核销的证据基线；本报告只做只读根因取证与历史账归并，不替代 12.3.0 的 release 实机分段计时。

---

## 1. 审计对象与第三个测试场景（Emerald Square）客观画像

### 1.1 SCGI 现役代码资产规模（属实，`main@c9017b61c` 逐文件统计）

- **Rust 侧共 13 个文件、8,512 行**：
  - `ash_renderer/src/render/passes/gi/` 10 个文件共 **7,402 行**：`mod.rs`（2,284）、`gi_port.rs`（1,449）、`table.rs`（1,069）、`screen_gather.rs`（1,007）、`volume.rs`（550）、`estimation.rs`（379）、`patch_view.rs`（184）、`filtering.rs`（176）、`gi_gpu.rs`（155）、`patch_allocation.rs`（149）。四大千行文件（`mod.rs`/`gi_port.rs`/`table.rs`/`screen_gather.rs`）合计 5,809 行，占 `passes/gi/` 总量的 **78.5%**。
  - 外围接线 3 个文件共 **1,110 行**：`driver/render_loop/prepare/gi.rs`（600）、`overlay/tool_window/gi.rs`（427）、`remote/features/gi.rs`（83，12.1.3 收口后的薄协议壳）。
- **WGSL 侧共 24 个文件、3,810 行**：
  - `ash_renderer/shaders/common/` 9 个文件共 **955 行**：`gi_cell.wgsl`（409）、`gi_sampling.wgsl`（207）、`gi_lookup.wgsl`（117）、`gi_compression.wgsl`（93）、`octahedral.wgsl`（41）、`gi_ring.wgsl`（27）、`gi_bounce.wgsl`（21）、`gi_light_sample.wgsl`（20）、`gi_emissive.wgsl`（19）。
  - `ash_renderer/shaders/scene/gi/` 15 个文件共 **2,855 行**：`estimation.wgsl`（574）、`patch_view.wgsl`（331）、`patch_alloc.wgsl`（289）、`screen_gather.wgsl`（277）、`emissive_build.wgsl`（262）、`defrag.wgsl`（162）、`spatial_filter.wgsl`（160）、`voxel_wire.wgsl`（144）、`light_sampling.wgsl`（118）、`denoise.wgsl`（112）、`upsample.wgsl`（110）、`scrolling.wgsl`（91）、`bounce_alloc.wgsl`（90）、`temporal_filter.wgsl`（86）、`eviction.wgsl`（50）。
- **现役 SCGI 总代码量：37 个文件、12,322 行**（不含耦合调用方 `gbuffer_composite.wgsl`、`tlas_build.wgsl`、`raytracing.wgsl`、`draw_frame.rs`、`ray_tracing_frame_draw.rs`）。

### 1.2 第三个测试场景（`emerald/emerald_square_day/EmeraldSquare_Day.gltf`）实情（属实，glTF 元数据与源码核实）

Emerald Square 与常用室内测试场 Sponza 存在一个数量级以上的几何、材质与尺度落差，集中放大了当前 SCGI 架构的全部薄弱点：

| 维度 | Sponza（室内中庭） | Emerald Square（户外街区） | 对 SCGI 的直接冲击 |
|---|---|---|---|
| 世界包围盒对角线 | ~34 m | **~344.6 m**（10×） | 默认 Volume 半径仅 62 m，远景与初始机位大面积落出 Volume 外 |
| 几何规模 | 小型单体架构 | 159 mesh / 278 primitive / 1,035 node → **2,476 实例化 primitive、9,996,062 三角形（~10M tris）** | TLAS 每帧全量 `BUILD` + 高深度遍历压力剧增 |
| 自发光材质 | 极少 | 220 材质中 **12 个自发光材质 → 101 实例 / 228,374 自发光三角形**（单 primitive 最大 **16,094 三角形**） | `emissive_build.wgsl` 单线程双遍历串行 32,188 次循环 + 7× 溢出 32,768 上限 |
| 透明与镂空材质 | 极少 | **29 个 `ALPHA_MODE_MASK`（964 实例，树冠/栅栏/招牌）** + **9 个 `ALPHA_MODE_BLEND`（20 实例，玻璃）** | RT 全部标为不透明实心块，树冠与玻璃把阳光/天空死死挡住 |
| 天空裸露率 | 低（室内封闭） | 极高（约 50%～75% GI 射线打空到天空） | 每次 miss 执行 16 步完整大气物理 raymarch，寄存器爆炸 |
| 自动光照与曝光标定 | 室内默认 | 对角线 ≥ 150 m 自动切 `OUTDOOR_SUN = (55°, 135°, 100,000 lx)`、`ExposureSettings.key = 0.04`（`scene/content/camera.rs:37-60, 161-257`） | 100,000 lx 直打 `RGBA16F`（上限 65,504）导致 `+Inf`/`NaN` 污染整块屏幕 |
| 历史实测 GPU 耗时 | ~2.0–2.3 ms（11.8 基线） | **8.33～9.70 ms**（`10/施工计划:58-64`、`11.8.1:15-22`）；关 GI 后 `gpu_total` 18.27 → 9.75 ms，GPU 占用 ~100% → ~55%；关 RT 后 `gpu_gi_ms` 9.7 → 0.94 ms（−8.76 ms） | 说明耗时绝非单一参数过高，而是显存放置、RT 热路径、自发光重建与屏幕链共同拖垮 GPU |

> **核实口径说明**：上表 Emerald Square 的 8.33～9.70 ms 属于 2026-11-26 / 2026-12-07 历史实测，且当时缺乏 GI 分段 GPU 计时器；12.3.0 开工后须在 release 构建下补齐 5 段 GPU timestamp 与强制更新开关，取得当前代码基线上的精确分段毫秒归因（标注为**待 12.3.0 实测**）。

---

## 2. 六大症状根因矩阵（逐条源码实证）

### 症状一 & 二：GI 耗时约 10 ms、占满 100% GPU

| 编号 | 级别 | 根因 | 源码实证（属实） | 性能杀伤机制 |
|---|---|---|---|---|
| **P-1** | **P0 致命** | **全部 ~47.7 MiB GI SSBO 落在系统内存（PCIe），而非 `DEVICE_LOCAL` 显存** | `buffer_role.rs:120-124`（`BufferRole::Storage` 强制 `HOST_VISIBLE`、偏好 `HOST_CACHED\|HOST_COHERENT`、不含 `DEVICE_LOCAL`）；`memory_contract.rs:53-80`（`find_type` 最大化 preferred 计数，系统内存得分 2 压过 BAR 得分 1，绝不选纯 `DEVICE_LOCAL` 显存）；`passes/gi/table.rs:562-677`（全部 16 个 GI SSBO 均传 `BufferRole::Storage`，无一使用 `BufferRole::DeviceStorage`） | `cell_patch`（8 MiB）、`cell_marks`（8 MiB）、`patch_irradiance`×2（8 MiB）、`filtered_irradiance0/1`（8 MiB）、`emissive_triangles/spans`×2（8 MiB）、`patch_statistics`（3 MiB）、`patch_geometry`（2 MiB）等高频随机查找表与全局原子计数器**每次读写都跨 PCIe 总线访问主机内存**，吞吐跌 1～2 个数量级，彻底堵死显存控制器与 SM 发射 |
| **P-2** | **P0 致命** | **`emissive_build.wgsl` 1 线程处理 1 物体串行双循环 + 131K 固定派发 + 7× 溢出** | `prepare/gi.rs:371-383`、`estimation.rs:209-211`（每次 `Full` 帧含相机移动 0.5 m 即按 `OBJECT_TABLE_CAPACITY = 131,072` 派发 2,048 wg 并跨 PCIe 清零 2 MiB `emissive_spans`）；`emissive_build.wgsl:65-67, 120-156, 253-261`（只要 `tex_emissive != NO_TEXTURE` 即判定自发光而不跳过黑三角；单线程对同一物体的全部三角形串行扫两遍并逐三角 mip-0 采样贴图） | Emerald Square 最大自发光 primitive 含 **16,094 三角形**，导致单个 warp lane 串行迭代 **32,188 次**、长期霸占 SM 尾延迟；228,374 自发光三角形超出 `GI_EMISSIVE_CAPACITY = 32,768` 达 **7 倍**，85.7% 靠原子竞争随机丢弃 |
| **P-3** | **P0 致命** | **每条未命中 GI 射线内联 16 步完整大气物理 Raymarch** | `estimation.wgsl:79-84, 441`、`common/sky.wgsl:13, 186-230, 232-343`、`passes/gi/mod.rs:928-943`（`ESTIMATION_PIPELINE` 未绑定 `ibl_set` 的 `env_cube`） | 户外场景 50%～75% GI 射线打空，每条 miss 执行 16 步 Rayleigh+Mie+Ozone Chapman 积分（地平线带甚至双次 raymarch，约 160～200+ 超越函数），导致 VGPR 严重溢出、occupancy 塌陷与严重 warp 分化；而 `env_cube` mip 0 已预烘焙完全等价的无太阳盘 `sky_radiance(dir, false)` |
| **P-4** | **P0 严重** | **全分辨率与 1/4 分辨率屏幕链 `flat_normal` / `mat4` 运算爆炸 + 1D 扫描线派发** | `screen_gather.wgsl:102-128, 172-198`（每次 `gather_one` 调 2 次 `flat_normal`，体积外像素再跑 **16 次 fallback 循环**，单像素最高 ~300 次深度读与 ~300 次 `mat4` 乘法）；`denoise.wgsl:51-54, 62-97`（每像素每趟调 10 次 `scgi_stable_guide_normal` ≈ 50 次深度读与 50 次 `mat4`）；`upsample.wgsl:48-51, 68-98`（**全分辨率每像素调 5 次 `scgi_stable_guide_normal` = 25 次全分辨率深度读 + 25 次 `mat4`**，1600×900 单帧即 3,600 万次 `mat4`）；四个屏幕 pass 全部使用 1D `@workgroup_size(64)` | 屏幕链失去 2D 纹理局部性、L1/L2 缓存抖动；Emerald Square 启动/远景像素大量落在 62 m Volume 之外，全触发 16× 体积外死循环，把屏幕链拖成纯算力黑洞 |
| **P-5** | **P1 严重** | **TLAS 每帧无条件全量 `BUILD` 且用 `PREFER_FAST_BUILD`** | `render/ray_tracing/tlas.rs:72, 215`、`driver/render_loop/prepare/ray_tracing.rs:110` | 即使 `scene_clean == true` 甚至 GI 处于 `Frozen`/`ScreenOnly`，仍每帧从头构建近千万三角形的 TLAS；且使用 `PREFER_FAST_BUILD` 而非静态/半静态友好的 `PREFER_FAST_TRACE`，直接拉慢所有 RT 光线遍历 |
| **P-6** | **P1 严重** | **65,536 静态全池派发、无 Indirect Dispatch、僵尸槽双算、Warmup 超预算与全局原子竞争** | `passes/gi/mod.rs:1388-1425`（`estimation`/`spatial_filter`/`temporal_filter`/`eviction` 恒派发 65,536 线程 / 1,024 wg，滤波关闭时仍派发 1,024 wg 跨 PCIe 拷贝 4 MiB）；`defrag.wgsl:14-15, 117-143`（搬移后未将旧 `patch_cell[src]` 置 INVALID，且 `estimation.wgsl:352`、`spatial_filter.wgsl:150`、`temporal_filter.wgsl:54` 缺 `cell_patch[cell] == slot` 校验 → 僵尸槽被重复光追与滤波）；`estimation.rs:236-262`（`plan_estimation_budget` 漏乘 `4×～8×` warmup 倍率）；`estimation.wgsl:113,127,219,284,439`（每射线直接打同一 cache line 做全局 `atomicAdd`）；`estimation.wgsl:268-300, 479-500`（自发光重连接射线不剔除背面/零面积/黑三角，`raytracing.wgsl:46` 缺 `RAY_FLAG_TERMINATE_ON_FIRST_HIT`）；`estimation.wgsl:426-443, 551-562`（额外占用 24 个 VGPR 及多做 1 次 5-tap 阴影采样仅写未消费诊断 `.w`）；`estimation.wgsl:167`（命中反照率硬采样 mip 0） | 活跃 patch 仅数千时仍空转 65,536 线程；镜头扫过新区域时 warmup 绕过预算形成射线海啸；热路径寄存器、阴影射线与全局原子多处白费 |
| **P-7** | **P2 中等** | **14～18 道串行全局 `COMPUTE_SHADER` 内存屏障与 2～8 次 1-wg `defrag` 串行派发** | `passes/gi/mod.rs:1364-1449`、`render/core/record/compute.rs:40-63` | 整条 GI 链每步全队列排空（`SHADER_WRITE → SHADER_READ|WRITE`），无并发重叠且 `defrag` 多次微小 1-wg 派发空占管线气泡 |

---

### 症状三：推拉/旋转相机时闪烁、光照跳变与不稳定

| 编号 | 级别 | 根因 | 源码实证（属实） | 闪烁与跳变机制 |
|---|---|---|---|---|
| **S-1** | **P0 致命** | **跨帧单缓冲 GPU 数据竞争（F33）与三处 Vulkan 同步/初始化漏洞** | ① `screen_gather.rs:283`、`待修复清单.md:176`（`ScgiTargets.irradiance`/`l0`/`l1` 全为单缓冲，`MAX_FRAMES_IN_FLIGHT = 2` 下帧 N+1 上采样写入与帧 N 合成读取跨提交无同步）；② `patch_allocation.rs:49`、`compute.rs:60`、`passes/gi/mod.rs:1368-1375`（`patch_alloc` 尾屏障为 `Handoff::ComputeFragmentRead`，仅含 `SHADER_READ` 缺 `SHADER_WRITE`，与后续 `emissive_build`/`estimation` 存在 WAW 竞争）；③ `ray_tracing_frame_draw.rs:83-85`（直调 `blas.record_builds` 绕过 `RayScene::record_blas_builds` `render/ray_tracing/mod.rs:121-143`，缺失 `ACCELERATION_STRUCTURE_BUILD_KHR` 源阶段屏障）；④ `draw_frame.rs:208 vs 238`（Frozen 态同宽高比 resize 先读旧 `history_ready` 再重建未初始化图像）；⑤ `prepare/gi.rs:351`（重开 GI 时 `history_valid` 忽略 `history_contiguous`） | 帧间新旧间接光图像混叠撕裂，移动或 resize 时画面整体抖动甚至闪现未初始化垃圾内容 |
| **S-2** | **P0 致命** | **八面体方向桶缺 `arbitraryRotation` 导致 6 个轴对齐法线全压在桶缝/四角点上 + 缺体素平面防 Z-fighting 微扰** | `common/octahedral.wgsl:31-35`（9.10 审计曾误归为 P2 C11）；`common/gi_cell.wgsl:115`（无 Unity `GetVoxelWarpOffset` 法线偏置/体素微扰） | 建筑场景的地面 `(0,1,0)` 与正交墙面 `(±1,0,0)/(0,0,±1)` 全部精准落在 4×4 八面体格网的缝线与 4 桶交点上；深度差分 `flat_normal` 的 `1e-5` 浮点抖动与 `floor(p/voxel)` 整数边界令墙面和地板每帧在 2～4 个方向桶与相邻体素间疯狂翻跳 |
| **S-3** | **P0 致命** | **世界空间 GI 命中点复用相机视锥 CSM（9.10 P1-B5）** | `estimation.wgsl:175`、`common/shadow.wgsl:171-184, 245-255` | 位于相机背后（`view_depth < 0`）或主视锥外的 GI 射线命中点查 CSM 时默认回退 `vis = 1.0`（100% 满额 100,000 lx 阳光！）。一旦旋转相机，原本背阴的建筑立面与室内角落反复进出视锥，反射光在 0.0 与 1.0 之间成片闪烁 |
| **S-4** | **P0 致命** | **11.8 `ScreenOnly` 门控在相机运动期间引发五连环破坏** | `prepare/gi.rs:185, 259, 318-321, 330`、`passes/gi/mod.rs:445-454`、`temporal_filter.wgsl:64-66`、`estimation.wgsl:355-362`、`eviction.wgsl:33-49` | ① 旋转相机进入 `ScreenOnly` 冻住 `estimation`，但 `patch_alloc` 仍分配 `update_count=0` 的空 patch，新转入视野保持亮天空 IBL 直到停稳 `CATCH_UP_FRAMES=8` 帧才突然压暗；② `ScreenOnly` 仍递增 `frame_index`，切回 `Full` 时破坏 `expected_frame == frame_index - 1`，**瞬间清零全部 65,536 个 patch 的时域历史**；③ 奇数次 `ScreenOnly` 翻转 `frame & 1` 乒乓槽奇偶，用旧帧覆写新帧；④ `ScreenOnly` 清零自发光三角计数 `counters[slot][14]`；⑤ 持续 240 帧 `ScreenOnly` 后触发 rank-1 弹射 patch 集体误淘汰；此外 `step_gi_gate` 早于 `prepare_gi` 判定 `offsets_changed`，导致每移动 0.5 m 爆发一次 `Full` 尖峰与状态误报 |
| **S-5** | **P0 严重** | **100,000 lx 户外直光与无钳位 `1/d²` 自发光击穿 `RGBA16F`（65,504 上限）** | `screen_gather.rs:31, 49`（`scgi_l0` / `irradiance` 为 `RGBA16F` 且以未预曝光物理单位存储）；`estimation.wgsl:278-299`（`distance < 0.02` 时 `tmax` 变负、`1/d²` 无最小值钳位、Mie 前向尖峰无上限） | 户外直光或近距自发光产生 `> 65,504` 的 `+Inf`/`NaN`，写入 `scgi_l0` 后经 `denoise.wgsl` 3×3 空间滤波迅速扩散为 68×68 像素以上的亮白/纯黑闪烁方块 |
| **S-6** | **P1 严重** | **无反遮挡校验的 `history_seed`、逐帧瞬移的 `patch_geometry`、无回退硬级联边界、屏幕链无时域稳定** | `patch_alloc.wgsl:105-149, 241-246`（重投影不校验深度/法线差异，前景亮色直接糊到新露出的背景墙上；每帧非原子覆写 `patch_geometry` 使射线起点在 0.5～4.0 m 体素内反复跳动）；`gi_cell.wgsl:97-111`（按连续 `camera.pos` 扫过 `7.75/15.5/31/62 m` 硬球壳，细级联缺槽时**不回退更粗级联**、直接闪回亮天空 IBL，级联间无混合）；`screen_gather.wgsl`（1/4 分辨率仅靠旋转 `offsets[1]` 60 Hz 抖动，屏幕侧零时域重投影滤波） | 推拉相机时地面与墙面出现随距离推进的同心亮环/跳色带、新露出区域拖影、细部 60 Hz 块状闪烁 |

---

### 症状四：时序上收敛不够快

| 编号 | 级别 | 根因 | 源码实证（属实） | 收敛拖慢机制 |
|---|---|---|---|---|
| **C-1** | **P0 严重** | **双层串联超慢 EMA + `history_seed` 锁死 `update_count = 16`** | `estimation.wgsl:318-325`（`UPDATE_MAX=32` 后滞后高达 **`0.995`**，半衰期 ≈ 138 帧）；`temporal_filter.wgsl:45-46, 68-76`（又无条件再叠一层 `w = 0.925` 的慢 EMA，无亮度漂移钳位）；`patch_alloc.wgsl:282`（`history_seed` 硬置 `update_count = 16`，直接跳过 `old_count == 0` 的 4×～8× warmup 且把前 16 帧权重锁死在 `16/17..31/32`） | 开关灯、太阳转动或背景反遮挡后，新光照必须依次穿透两层滞后滤网，肉眼可见 1～3 秒的“缓慢追光”延迟（亦直接印证 10.8 判定线 ② 未达与 `待修复清单` F34） |
| **C-2** | **P1 中等** | **1/16 屏幕轮转分配延迟 + `stride` 稀释 + 均匀半球高方差 + `defrag` 破坏 RNG 种子** | `patch_alloc.wgsl`（4×4 子像素 16 帧才扫全一遍）；`estimation.rs:236-262`（超预算时乘 `stride` 轮空）；`estimation.wgsl:433`（均匀半球而非余弦加权，低仰角大量浪费射线）；`defrag.wgsl`（搬移槽位改变 `patch_idx`，打断 `low_bias_hash_32(patch_idx)` 准蒙特卡洛序列） | 新区域长达 16 帧才配齐 patch，分配后低质量均匀采样需数十帧才能压平噪点 |
| **C-3** | **P2 诊断失真** | **`converged_ratio` 诊断只抽检最老的 `0..64` 号槽位** | `passes/gi/gi_port.rs:466-485`（11.8.1 已实测其恒为 `1.0`） | 工具链和门控完全看不见真实未收敛 patch 比例，掩盖了真实收敛滞后 |

---

### 症状五：光照不好看，缺乏鲜明柔和的全局光真实感

| 编号 | 级别 | 根因 | 源码实证（属实） | 观感破坏机制 |
|---|---|---|---|---|
| **Q-1** | **P0 致命** | **964 个 `MASK` 树冠/栅栏与 20 个 `BLEND` 玻璃在 RT 中全部当成不透明实心块（9.10 P1-B8）** | `render/ray_tracing/blas_registry.rs:110`、`shaders/scene/ray_tracing/tlas_build.wgsl:52-54` | Emerald Square 行道树树冠变成巨型实心水泥球、建筑玻璃墙变成不透光铁板，彻底堵死日光与天光穿透，街道与建筑立面一片死暗发闷 |
| **Q-2** | **P0 致命** | **Medium 档多跳实际处于半残状态（`bounce_alloc = false`）且启用时心跳仍被非原子覆写** | `passes/gi/mod.rs:544, 755`、`table.rs:297`（Medium 默认 `bounce_alloc = false`，10.8 实测未开时多跳命中率仅 ~3.8%）；`estimation.wgsl:132 vs 573`（非原子写 `patch_statistics` 覆写 rank-1 心跳） | 阳光反射后的二次、三次间接弹射在相机不可见表面几乎无法建槽，背阴面、屋檐下和深巷失去温暖的二次色彩反弹（color bleeding） |
| **Q-3** | **P0 严重** | **方向性 L1 色彩被压缩成单通道灰度（9.10 C13）** | `common/gi_compression.wgsl:65-87`（把 RGB 三通道 L1 压成标量 `mean(l1)/mean(l0)` 塞进单个 `RGBA8`） | 丢失“上方冷蓝天光 + 下方暖色地面反弹”的方向色差，凹凸细节与法线贴图立体感全平，画面发闷发灰 |
| **Q-4** | **P0 严重** | **合成端 `ibl.specular` 零遮蔽 + `micro_ao` 二次压黑漫反射 GI** | `gbuffer_composite.wgsl:253, 260`（漫反射换成了有遮蔽的 SCGI，但高光项仍无脑叠加 100% 未遮蔽户外天空 `ibl.specular`，同时把 `micro_ao` 再乘一遍到已带近场遮蔽的 SCGI 上） | 阴影区与背阴墙面覆盖一层惨白发灰的蓝白色塑料反光（“泛灰/没质感”的首要元凶之一），缝隙处又过度发黑 |
| **Q-5** | **P0 严重** | **`spatial_filter.wgsl` 跨墙无边界模糊（最大 17 m 对角线漏光）** | `spatial_filter.wgsl:80-134`（在 3.0 体素半径内平滑，级联 3 达 12～17 m，且**无平面距离、法线点积、同级联检验**） | 室外阳光直接穿透薄墙、门廊与转角渗进阴暗房间，明暗交界糊成一团、失去干净的柔和对比 |
| **Q-6** | **P1 严重** | **覆盖率悬崖与亮蓝边缘光晕** | `common/gi_cell.wgsl:21`（`DEPTH_EDGE_RELATIVE = 0.015`，而 CPU 镜像 `volume.rs:197` 已漂移为 `0.05` —— 大于 25 m 的路面/树叶 `flat_normal` 全判失效）；`upsample.wgsl:84-108`（双边权重 `pow(dot, 8)` 塌陷到 0 时无最近有效邻居兜底，`coverage = 0` 直接回退亮天空 IBL） | 物体轮廓、草叶和远景路面周围嵌着一圈刺眼的亮蓝/亮白轮廓光晕 |
| **Q-7** | **P1 中等** | **五处物理着色/光源口径错误** | ① `estimation.wgsl:167`（命中漫反射漏乘 `(1 - metallic)`，金属面错误发散漫反射反弹）；② `estimation.wgsl`（世界法线未用逆转置矩阵 cofactor 变换，非均匀缩放物体法线歪斜）；③ `estimation.wgsl`（未计直接命中的 `material.emissive` 且缺 MIS，9.10 C6/B1/B2）；④ 自发光量纲与合成端差 6,250×（9.10 C25）；⑤ `estimation.wgsl:318-325`（逐 RGB 通道独立计算滞后系数导致过渡期偏色）；⑥ 真实场景 `PointLight`/`SpotLight` 未接入 GI 光源采样清单（9.10 P1-B7）且聚光灯用均匀球面 PDF（P1-B4）；⑦ `patch_view.wgsl:99` 忘翻背面法线 | 色彩饱和度失真、局部人造灯不参与全局光、自发光亮度与屏幕直视割裂 |

---

### 症状六：代码结构与可读性差

| 编号 | 级别 | 根因 | 源码实证（属实） | 维护与阅读代价 |
|---|---|---|---|---|
| **A-1** | **P0 严重** | **四大巨型单文件吞掉 78.5% 的 GI Rust 代码** | `passes/gi/mod.rs`（2,284 行，混装设置/指纹/四档/门控状态机/管线描述/14 个 pass 调度录制）、`gi_port.rs`（1,449 行，混装 BRP 协议解码/手写字节偏移反序列化/探针采样/JSON 拼接）、`table.rs`（1,069 行，混装 304B UBO 打包/16 buffer 分配/3 套 descriptor set 布局）、`screen_gather.rs`（1,007 行，混装 4 个 pass 资源/管线/录制） | 单文件动辄上千至两千行，阅读一个开关或追一条数据流必须在多个巨文件间上下翻滚数千行 |
| **A-2** | **P1 严重** | **配置与管线样板 6×～7× 机械重复 + 硬编码原始字节偏移** | `GiSettings` 字段在 `mod.rs`（struct / Default / Key / Quality / 单测）、`gi_port.rs`（SetParams / 校验 / JSON）、`overlay/tool_window/gi.rs` 重复 6～7 遍；`gi_port.rs` 大量手写 `u32::from_le_bytes(raw[offset..])` 原始偏移；10 个高度雷同的 `*Draw` 结构体；16 对重复的 `PipelineDesc` + getter | 增删一个 GI 参数要同步改 6～7 处且极易漏打包（10.8 `bounce_alloc` 第 236 字节漏打包即血淋淋先例） |
| **A-3** | **P1 中等** | **门面泄漏、17 参巨函数、门控跨 4 文件纠缠** | `render/mod.rs:154-184` 仍对外平铺重出口约 55 个 GI 内部符号；`driver/render_loop/prepare/gi.rs` 的 `prepare_gi()` 多达 17 个参数；`GiGateState` 散落于 `passes/gi/mod.rs`、`gi_gpu.rs`、`prepare/gi.rs`、`draw_frame.rs` 四处互相猜状态 | 上下游职责边界模糊，修改调度极易引入 `step_gi_gate` 早于 `offsets_changed` 这类隐蔽时序 bug |
| **A-4** | **P2 中等** | **UI / BRP 校验分叉与文档严重失真** | ① `overlay/tool_window/gi.rs` 缺 View 16 且拖动滑杆不刷新 `GiQuality::of(gi)`；② `gi_port.rs:214` 校验 `light_samples` 允许 `1..1024` 而实际被夹紧到 256；③ `overlay/tool_window/direct_light.rs:167-168` 户外预设按钮把 azimuth 与 elevation 写反；④ `.agents/docs/笔记/SCGI/` 仍指向已迁走的 `surface_cache.rs`、旧 304B UBO 与旧 16 绑定 | 控制面真源失同步、新人/AI 读笔记被旧架构误导 |

---

## 3. 历史遗留账统一归并映射

本次 12.3 全量优化不是另起炉灶丢下旧账，而是把 9.10、10.8、11.8 与 `待修复清单` 中长期挂在 SCGI 上的未清项一次性打包归位：

| 来源与编号 | 原问题摘要 | 12.3 承接子段 | 处置方式 |
|---|---|---|---|
| **9.10 P1-B1 / B2** | 命中点自发光面积采样与直接命中 MIS / 能量权重 | `12.3.2` + `12.3.4` | 在重写自发光表与 `estimation` v2 时一次性接入直接命中 emissive + MIS |
| **9.10 P1-B4 / B7** | 聚光灯均匀球面 PDF（B4）；真实场景 `PointLight`/`SpotLight` 未送入 GI（B7） | `12.3.2` | 接入真实场景点光/聚光上传与重要性采样 PDF |
| **9.10 P1-B5** | 世界空间 GI 复用相机视锥 CSM 导致视锥外强制亮太阳 | `12.3.4` | 替换为方向光 1-hit 硬件阴影射线（彻底脱离相机视锥） |
| **9.10 P1-B6 / C11 / C13** | 法线/体素偏置与八面体 `arbitraryRotation`（C11）、全彩 L1 压缩（C13）、能量/权重细项（B6） | `12.3.3` + `12.3.6` | 升级为 P0 根治：八面体旋转、体素偏置、RGB 三通道 L1 保留 |
| **9.10 P1-B8** | RT 求交忽略 `ALPHA_MODE_MASK` 与 `BLEND` | `12.3.2` | TLAS 剔除 `BLEND` 玻璃；`MASK` 树冠/栅栏切非不透明 BLAS + candidate alpha test |
| **9.10 P1-D4** | `GI_EMISSIVE_CAPACITY = 32,768` 在 Emerald Square 溢出 7× | `12.3.2` | 黑三角预剔除 + 扩容/加权池 + 溢出明确上报 |
| **9.10 P1-B9** | BLAS ledger 全量扫描开销 | 待 D8 裁定 | 若 12.3.0 实测为 CPU 显著项则并入 12.3.2，否则保留至 12.4 或后续 CPU 段 |
| **10.8 顺延 ②⑥** | ② 播种收敛无差异；⑥ 屏幕解析噪声不随样本数变化 | `12.3.3` + `12.3.5` + `12.3.6` + `12.3.7` | 彻底修掉 `update_count=16` 锁死与双层慢 EMA，重写屏幕链与 1/4 时域稳定并重标定四档 |
| **待修复清单 F33** | 画面闪烁（`scgi_irradiance` 单缓冲跨帧竞争 + 档位瞬切） | `12.3.1` + `12.3.5` | 帧槽双缓冲隔离 + 废弃脆性 `ScreenOnly` 瞬切 + 无跳变冻结 |
| **待修复清单 F34** | 移动光影延迟（GI 慢收敛链 + 2 帧在飞 + 曝光速率） | `12.3.0` + `12.3.5` | 12.3.0 用 release 基线剥离 debug 放大；12.3.5 根治 GI 慢收敛链（自动曝光速率与 `MAX_FRAMES_IN_FLIGHT` 不强改，留作独立观察项） |
| **2026-12-10 回归** | `tools/gi_gather_test.py` 7/12（悬挑 `0.88 > 0.60` + ⑤A/B/C 失败） | `12.3.0` 定位 + 对应段修复 + `12.3.8` 核销 | 12.3.0 复现锁定根因，12.3.8 强制恢复 12/12 全绿 |

---

## 4. 关联文档

- 主施工计划：[施工计划：SCGI 全量优化](施工计划：SCGI全量优化.md)
- 段任务面板：[12.3 段 README](README.md)
- 12.3.0 原型复用：[记录-12.3.0强制更新开关原型](记录-12.3.0强制更新开关原型.md)
- 历史审计与遗留：[9.10 审计报告](../../9-表面缓存全局光照/9.10-SCGI与Unity7对照审计/审计报告.md)、[10.8 段 README](../../10-表现与使用体验优化/10.8-SCGI收敛与质量档位/README.md)、[11.8 段 README](../../11-代码学习和结构优化/11.8-SCGI静态收敛跳过/README.md)、[待修复清单](../../待修复清单/待修复清单.md)
