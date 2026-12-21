# 全量源码诊断报告：`ash_renderer` 全仓 351 文件分模块审计

> 审计日期：2026-12-15（纯只读源码审计，零代码改动）。
> 审计基线：仓库分支 `goal/12.4`（起点涵盖 `12.1`/`12.2`/`12.3` 收官主干 + `12.4.0`～`12.4.2` 实时演进；所有结论均区分当前代码事实与建议方案，并标明 12.4 进行中边界）。
> 覆盖范围：`ash_renderer/src/` **351 / 351 `.rs`（66,433 行，生产 60,332 行）** + `ash_renderer/shaders/` **84 / 84 `.wgsl`（10,026 行）** + `Cargo.toml`（62 行）+ `build.rs`（485 行）+ `ash_macros/src/lib.rs`（55 行）+ `examples/official_reference.rs`（128 行），**100% 逐文件通读，零跳过**。
> 上级文档：[步骤 13 README](README.md) ｜ [施工计划：全项目分模块重构总纲](施工计划：全项目分模块重构总纲.md)。

**一句话说明**：本文汇总对 `ash_renderer` 全仓全部 351 个 Rust 文件与 84 个 WGSL 着色器的 11 路逐行审计证据，按模块给出精确到 `file:line` 与符号名的结构债、同步隐患、VRAM/PCIe 浪费、功能 Bug、规范违规与跨模块接缝清单，作为步骤 13（`13.0`～`13.11`）十二段施工计划的唯一技术诊断底座；本文只记录源码实证事实与重构定位，不修改任何生产代码，也不替单段施工计划做具体排期与拍板裁决。

---

## 1. 全仓体量与量化健康快照（属实，2026-12-15 静态实测）

| 顶层模块 | `.rs` 文件数 | 总行数（生产行） | 非测试 `pub`/`pub(...)` 类型数 | 典型超大/核心问题文件 | 归属段号 |
|---|---:|---:|---:|---|---|
| `lib.rs` + `main.rs` | 2 | 166 (166) | 0 | `main.rs:77` 相机注释落后于 12.2 | `13.9` |
| `common/` | 4 | 293 (265) | 5 | 缺小端读取器与 PPM 编码、`OnceLog` 混居 `error_syntax.rs` | `13.1` |
| `render/core/` | 58 | 7,205 (6,989) | 71 | `context/init.rs` (645L)、`uploader.rs` (451L)、`swapchain.rs` (442L)、`one_shot_readback.rs` (424L)、`port_error.rs` 反向依赖 `passes::ibl` | `13.1` |
| `render/registry/` | 2 | 673 (190) | 0 | `HOST_LAYOUT_GATE` 仅 6 项漏全部 UBO、`ALL_PIPELINES` 缺唯一性单测 | `13.0` |
| `render/resident/` | 10 | 3,091 (2,860) | 16 | `instance_table.rs` (1,021L，9× `BufferRole::Storage`)、`mesh_pool.rs` (528L)、`light_store.rs` 帧槽计数 Bug | `13.2` |
| `render/ray_tracing/` + `passes/ray_tracing/` | 10 | 2,222 (1,943) | 14 | 双目录分裂、调试图捆绑 GI 集浪费 33–132 MiB、3 处 AS 泄漏、9 个错位 GI 单测 | `13.2` |
| `render/passes/visibility/` + `gbuffer/` | 13 | 3,210 (2,162) | 22 | `hiz.rs` (847L，实生产 735L，mip 0 死占 75% VRAM)、4 小 pass 混装、`gbuffer_pipeline` 写死 `32B` | `13.3` |
| `render/passes/lighting/` + `transparent/` | 10 | 1,856 (1,759) | 18 | `cluster.rs` (577L，`counts` 跨 PCIe 写)、`transparent` `collect→sort` 缺 WAW + 0 行跑 105 sort | `13.4` |
| `render/passes/sky/` + `ibl/` | 6 | 2,517 (2,415) | 8 | `ibl/environment.rs` (**1,452L 全仓第一大单体**、无 `IblGpu`、生产 `panic!`)、`sky` 缺真源与 `trace_outcome` 颠倒 | `13.5` |
| `render/passes/ssao/` + `reflection/` | 15 | 3,065 (2,963) | 17 | `reflection_targets.rs` (701L，**P0 漏清 history 泄漏+越界写**)、`ssao_upsample.wgsl` **P0 双边深度错** | `13.6` |
| `render/passes/post/` + `passes/overlay/` | 15 | 5,238 (4,427) | 48 | `post/` **4,632L 平铺**（`color_grading.rs` 1,107L、`color_scope.rs` 783L 10 类型）、缺 `OverlayGpu`、3 处真 Bug | `13.7` |
| `render/passes/gi/` + `shadow/` + `passes/mod.rs` | 49 | 10,140 (9,017) | 64 | **12.3/12.4 已重构标杆**；仅留极少数静态卫生项（1× `unreachable!`、6× `#[allow]`、8× 死 `Resource`、过期注释） | `13.11` |
| `render/frame/` + `stats/` + `render/mod.rs` | 14 | 2,544 (2,427) | 25 | `record_frame.rs` (512L)、`perf_ledger.rs` (602L，4× 查池 + `Composite` 双重记账)、`render/mod.rs` 296 出口 | `13.9` |
| `driver/` | 46 | 5,761 (5,514) | 24 | `draw_frame.rs` (713–720L)、`prepare/*` 7 域未下沉、`resize` 10× `wait_idle`、`blas_addresses` P0 双槽竞态、`bcn_cache` 5× `expect` | `13.8` / `13.9` |
| `scene/` | 35 | 7,048 (6,159) | 59 | `residency.rs` (1,025L，3 项 P1 状态机 Bug)、`instance_ledger.rs` (716L)、**3 目录循环依赖**、`camera_guard` 晚一帧 | `13.8` |
| `overlay/` | 27 | 6,599 (6,249) | 40 | `tool_window/mod.rs` (788L)、`entity_tree.rs` (742L)、**B1～B6 六项实抓 Bug**、UI vs BRP 大面积范围漂移 | `13.10` |
| `remote/` | 35 | 4,533 (4,533) | 50 | 93 BRP 方法；`grading`/`render_settings` 567L 胖壳、3 处非原子写、`ring_census` 28 处硬编码偏移、`perf_stats` 37× 克隆 | `13.10` |
| **合计** | **351** | **66,433 (60,332)** | **481** | ≥800 行 5 个 / ≥500 行 30 个 / 多共享类型文件 111 个 / 生产逃生口 12 处 / `#[allow]` 26 处（生产 23） | `13.0`～`13.11` |

---

## 2. 全仓最高优先级实抓问题总榜（P0 / P1，全部附源码实证）

### 2.1 架构分层与循环依赖违例（3 项）

1. **`render/core` 反向依赖 `render/passes/ibl`**：`render/core/port_error.rs:111` `port_f16_at` 直接调用 `crate::render::passes::ibl::half_to_f32`（`passes/ibl/environment.rs:1431`），同时迫使 `gi`/`ray_tracing`/`reflection` 三个 pass 跨模块导入 `passes::ibl` → **归 `13.1` 下沉至 `common::bytes`**。
2. **`render/passes/gi` 横向依赖 `render/passes/ibl`**：`passes/gi/config/volume.rs:10` 与 `volume_tests.rs:188` 导入 `passes/ibl/octahedral.rs`（Shader 侧早已在 `shaders/common/octahedral.wgsl` 共享）→ **归 `13.1` 下沉至 `render/core/math/octahedral.rs`**。
3. **`scene/mechanism` 内部三目录闭环循环**：`assets/lod_groups.rs:20` → `generation/test_entities.rs:9` & `scene_gen.rs:4` → `editing/asset_ops.rs:14` → `assets/instance_ledger.rs` → **归 `13.8` 将 `spawn_lod_ladder` 迁回 `generation/` 破环**。
4. **跨层边界倒灌（2 项）**：`overlay/tool_window/color_scope.rs:252-263` 在 `Update` 阶段同步调 Vulkan `OneShotReadback` 阻塞队列（违背 `overlay/mod.rs:9` 纯 CPU 宣言）；`overlay/framework/paint.rs:18` 直接 `use ash::vk;` 并两度复制 55 行底层建图与上传代码 → **分别归 `13.7`（建 `OverlayGpu`）与 `13.10`（剥离 `Update` 回读至 `driver` `Last`）**。

### 2.2 P0 同步竞态、VRAM 泄漏与 Vulkan 规范违规（11 项）

| # | 归属 | 位置与符号 | 实证问题 |
|---|---|---|---|
| 1 | `13.1` | `render/core/device/context/init.rs:260-272, 106, 485` | `features2` pNext 同链挂 `PhysicalDeviceVulkan12Features` 与 `PhysicalDeviceBufferDeviceAddressFeatures`（违 `VUID-VkPhysicalDeviceFeatures2-pNext-02830`）；未预检 `texture_compression_bc` 与 `debug_utils` 扩展即启用 |
| 2 | `13.1` | `render/core/device/transfer/uploader.rs:71-104` | `Uploader::new` 创建 `blit_pool`/分配 CB 失败时早退，泄漏已建 `command_pool`/`blit_pool`（待修复清单 §3.4 残留项实证） |
| 3 | `13.1` | `render/core/device/barrier.rs:173-195, 205-245` | `ImageBarrier::record_with_memory` 静默丢弃 `MemoryBarrierDesc::{src_stage,dst_stage}`，迫使 `depth_read_only_to_attachment` 硬编 `COLOR_ATTACHMENT_OUTPUT` |
| 4 | `13.1` | `render/core/device/swapchain.rs:149, 314`、`one_shot_readback.rs:69, 162, 351`、`image_upload.rs:316` | `Swapchain::create` 未拦 0 尺寸、`destroy` 漏清 `images`；`OneShotReadback` 无 `byte_size` 越界校验、`readback_image_region` 未拒 `UNDEFINED`；blit 续批收尾屏障漏 `COMPUTE_SHADER` |
| 5 | `13.2` | `driver/drawlist/blas_addresses.rs:81-106` + `prepare/ray_tracing.rs:113` | `draw_frame` 只等当前 `slot` fence，`write_blas_addresses_all` 却循环覆写 `0..MAX_FRAMES_IN_FLIGHT` 全部两槽，对在飞 `1-slot` `tlas_build` 形成真实 CPU 写 vs GPU 读竞态 |
| 6 | `13.2` | `render/resident/assets/mesh_pool.rs:305-320`、`light_store.rs:134, 187`、`blas_registry.rs:136, 284`、`tlas.rs:111, 166`、`ray_tracing_readback.rs:37` | `MeshPool` 空池迁移录 `size=0` 拷贝（`VUID-01988`）；`LightLedger::dirty` 用倒计数非帧槽位图致跳帧漏写另一槽；3 处 AS 半建失败泄漏；`BlasRegistry::retire` 漏清 `pending`；`ray_tracing_readback` 拷后不还原 `GENERAL` 布局致连 dump 两次撞 VUID |
| 7 | `13.4` | `render/passes/transparent/transparent_passes.rs:231`、`cluster_port.rs:234`、`transparent_gpu.rs:99, 113` | `collect → sort` 用 `Handoff::ComputeRead` 漏 WAW `SHADER_WRITE`；`cluster_port` 与 `transparent_gpu` BRP 读回硬编码槽 0 且未同步 GPU |
| 8 | `13.5` | `render/passes/ibl/environment.rs:1219, 514-761, 802, 1076` | 生产 `panic!("IBL 管线在录制期已缺席")`；`new()` 裸句柄半建泄漏；`prepare()` 在 `queue_submit` 前乐观提交状态；首帧前调 `ibl_census` 对 `UNDEFINED` 图像转布局撞 VUID |
| 9 | `13.6` | `render/passes/reflection/reflection_targets.rs:245-294, 449-510`、`ssao_port.rs:76, 103`、`reflection_port.rs:186, 228` | **`ReflectionTargets::ensure` 重建漏清 `history_color`/`history_depth`**，每次 resize/切 `scale` 永久泄漏 4×2 张 `ColorTarget` 且下游恒绑旧分辨率图致越界写；清零缺后置屏障；SSAO/SSR BRP 传越界 `slot` 直接索引 panic |
| 10 | `13.7` | `render/passes/post/bloom.rs:606`、`color_scope.rs:672-679`、`post_gpu.rs:171` | 单缓冲 `bloom.up[0]` 进场屏障漏 `COMPUTE_SHADER` 与 `color_scope` 跨帧 WAR；`color_scope` fill→`atomicAdd` 缺 `SHADER_READ`；`read_exposure_state` 无 fence 读最旧槽 |
| 11 | `13.10` | `overlay/framework/paint.rs:65, 214-232` | `user_frees` 排在 `user_sets` 之前且 `AtlasMirror::fold` 不去重，导致最小化/跳过帧期间先 set 后 free 的用户贴图与 bindless 槽永久泄漏至退出 |

### 2.3 P1 隐蔽功能、数学与性能硬缺陷（16 项）

| # | 归属 | 位置与符号 | 实证缺陷与影响 |
|---|---|---|---|
| 1 | `13.2` | `render/passes/ray_tracing/ray_tracing_pipelines.rs:17` + `draw_frame.rs:205` | 调试图 `RGBA16F×2` 捆进 GI 集（默认 `debug=false` 浪费 **33–132 MiB VRAM**）；`gi_ray_set` 取于 `prepare_ray_tracing` 之前，首帧/resize 丢 1 帧 GI |
| 2 | `13.2` | `shaders/common/raytracing.wgsl:45` + `ray_debug.wgsl:65-74` | `ray_debug` 不确认 `FORCE_NO_OPAQUE` 候选致 MASK 树冠隐身；未用 cofactor 法线失真；每像素 2 次 PCIe `atomicAdd`（1080p 414 万次/帧） |
| 3 | `13.3` | `render/passes/visibility/hiz.rs:465-533, 436` + `visibility_port.rs:132, 186` | `HizPyramid` 全分 mip 0 永不写入却占 75% 显存，`read_hiz_census` 默认读回未初始化 mip 0 垃圾；`probe_occlusion_entries` 在实体循环内逐次整图 GPU 回读 |
| 4 | `13.3` | `driver/render_loop/prepare/culling/occlusion.rs:54-74 vs 139-151` | `OcclusionVerdict` 与 `FrameTrace` 判据优先级反转（预热帧两账矛盾）；跳过帧 `fill_u32` 后立即 `read_ring` 回读刚写的缓冲 |
| 5 | `13.4` | `render/passes/transparent/transparent_gpu.rs:65` + `transparent_passes.rs:178` | 0 透明行的纯不透明场景每帧仍跑 `fill` + `collect` + **105 趟 bitonic sort + 105 屏障** + `gather` + 空前向 pass；每帧 `sort_passes.clone()` 堆分配 840B |
| 6 | `13.6` | `shaders/scene/ambient/ssao_upsample.wgsl:29-37, 79-83` + `ssao.wgsl:141-142` | **【数学真 Bug，D2】** `ssao_upsample` 把 NDC 坐标喂给 `clip_w` 乘 `view_proj` 第 4 行，看 ±X/±Y 时双边深度差塌缩为 0 + 天空邻域未置 0 泛白；`ssao.wgsl` 12 次循环双 `mat4×vec4` 可用 1 次点积逐位等价替代 |
| 7 | `13.6` | `shaders/scene/reflection/ssr.wgsl:175, 221` + `reflection_composite.wgsl:49, 103` | `ssr.wgsl` 每步重复 `view_proj * p` 两次（白算 200 次 `mat4×vec4`/px）；`reflection_composite` 天空像素不提前返回致 `normalize(0)` 产 NaN 并空跑 9-tap |
| 8 | `13.7` | `shaders/post/exposure.wgsl:96-97` + `color_grading.rs:158` + `tod_grade.rs:32-68` | **【三项真 Bug，D2】** ① 自动曝光 `rate_brighten`/`rate_darken` 反转；② 手调中性时 `is_neutral` 漏检 `auto_wb_gain` 静默旁路 AutoWB；③ TOD `temperature_k` 绝对 K 与偏移 K 混用致 UI 滑杆破坏默认 |
| 9 | `13.8` | `scene/mechanism/assets/residency.rs:623, 568, 725, 377` | ① `eject_meshes_over_budget` 排序 `fb.cmp(&fa)` 反写（优先淘汰视锥内可见物）；② LOD 1..3 冷却在请求侧被完全绕过；③ `TickGateKey` 漏驻留字节/移动/删行致上传超预算不触发淘汰 |
| 10 | `13.8` | `driver/upload/prepare.rs:75-114` + `row_scan.rs:89` + `asset_readiness.rs:70` | `bcn_direct` 早于 `image_spec` 致非 RGBA8 误烘写盘且双扫 `has_alpha`；`seen`/`lod_seen` 分设可致同 mesh 双入批致命；`note_failure_*` 未清 `pending_*` 致失败双计为取消 |
| 11 | `13.8` | `scene/mechanism/host/{camera_guard.rs:18, 29, material_hook.rs:110}` + `editing/*` + `generation/*` + `interaction/*` | `camera_guard` 挂 `Update` 晚于 `SpawnScene` 一帧且 `despawn()` 误杀子树；`material_hook` 缺容器打 `info!`；`tint_rgba8` 毁有符号格式；5 处裸 `resource_mut` panic；`check_layout` 放行 `NaN`/`Inf`；失焦清 `RemoteMouseFeed::held` 可致 Remote 永久锁死 |
| 12 | `13.9` | `render/stats/perf_ledger.rs:485` + `frame_stopwatch.rs:70` + `driver/resize.rs:69` | `SegmentId::Composite` 填 `gpu_lighting_ms`（`T4→T6`）双重计入 GI/SSAO/SSR/Transparent；单帧 4 次独立 `vkGetQueryPoolResults`；单次 resize 连发 **10 次 `device_wait_idle()`** 且漏 `GiGpu` |
| 13 | `13.10` | `overlay/framework/ui.rs:356` + `tool_window/mod.rs:653, 759` | 停在 `Camera`/`DirectLight` 页调 `&mut self.light_gizmo` 令 `light_gizmo_changed()` 恒真 → 触发每帧全量重跑 egui + 镶嵌死循环 |
| 14 | `13.10` | `overlay/tool_window/{frame_stats.rs:75, color_scope.rs:181, entity_tree.rs:374, 429}` | 分位数样本数恒显 `3`；单帧采样按钮永不回读显示；`entity_tree` 独占 `&mut World` 每帧空转且 `flatten()` 击穿 BCn 负缓存 |
| 15 | `13.10` | `remote/features/{grading.rs:130, render_settings.rs:32, 123}` | `color_grading_set`/`bloom_set`/`exposure_set` 3 处非原子部分写入且缺 `is_finite()`（`NaN` 绕过 TOD 升序检查）；`bloom_set.current` 漏 `tonemap_strength` |
| 16 | `13.10` | `remote/census/{perf.rs:37-113, monitor.rs:39, ring_census.rs:29-54}` | 单次 `perf_stats` 触发 **37 次 2048 帧全量快照拷贝（~12.7 MB）+ 78 次排序**；`ring_census` 28 处裸偏移与私有布局脱耦且是 `remote/common/readback.rs` 唯一残余消费者 |

---

## 3. 横切专项审计矩阵

### 3.1 `BufferRole::Storage`（HOST_VISIBLE / PCIe 系统内存）全仓 19 处归因表

> 机制：`MemoryContract::find_type`（`memory_contract.rs:53-72`）使 `BufferRole::Storage`（偏好 `HOST_CACHED|HOST_COHERENT`）在独显上必然落入 PCIe 系统内存。全仓生产代码共 19 处使用，逐一判别如下：

| 落点 | 缓冲与容量（×2 槽） | 读写形态 | 诊断与归属段 |
|---|---|---|---|
| `instance_table.rs:422` | `mark_rings` (b3, 2 MiB) | GPU 写/读（仅诊断回读与关档填 1） | **错放 PCIe** → `13.2` 迁 `DeviceStorage` |
| `instance_table.rs:424` | `occ_mark_rings` (b6, 2 MiB) | 仅 GPU 写、无 GPU 读（仅诊断） | **错放 PCIe** → `13.2` 迁 `DeviceStorage` |
| `instance_table.rs:436` | `lod_level_rings` (b8, 2 MiB) | GPU 读旧写新（仅初始化/诊断） | **错放 PCIe** → `13.2` 迁 `DeviceStorage` |
| `instance_table.rs:434` | `lod_table_rings` (b7, 12 MiB) | CPU 低频增量写 / GPU 3 pass 每帧读 | 低频错放候选 → 见总纲 **D4** |
| `instance_table.rs:419, 421, 426, 438, 445` | `model`/`material`/`presence`/`gap`/`blas_addr` | CPU↔GPU 热交换通道（总 32 MiB） | 维持 `Storage`（`13.2`/`13.8` 消每帧堆分配与修 `blas_addr` 竞态） |
| `lighting/cluster.rs:313` | `counts` (b3, 261 KiB–1 MiB/槽) | 仅 GPU 写、**零 GPU 读**（仅 BRP） | **错放 PCIe** → `13.4` 迁 `DeviceStorage` 或删 b3 |
| `lighting/cluster.rs:299`、`light_store.rs:38` | `uniforms` (160B)、`lights` (16 KiB) | 小体积 CPU→GPU 帧环（易进 L2） | 合理保留 |
| `transparent/transparent_targets.rs:81` | `counts` (4B) | GPU **`atomicAdd` 跨 PCIe 竞争** | **错放 PCIe** → `13.4` 迁 `DeviceStorage` + `cmd_fill_buffer(0)` |
| `post/exposure.rs:274` | `measures` (9 KiB) | 纯 GPU 内部测光桶（CPU 从不碰） | **错放 PCIe** → `13.7` 迁 `DeviceStorage` |
| `post/exposure.rs:259, 281` | `neutral` (16B)、`states` (16B) | 极小初始化/读回态 | 合理保留（`13.7` 修读取同步） |
| `passes/ray_tracing/ray_tracing_targets.rs:82, 111` | `stats` (8B，2 处建/rebuild) | 极小调试统计，但每像素 `atomicAdd` | `13.2` 改 workgroup 归约降 64× 且 resize 不重建 |
| `passes/gi/resources/table.rs:191` | `light_samples` (16 KiB) | CPU 每帧打包活灯表给 GI | 12.3 已精简验证，保持不动 |

### 3.2 生产逃生口（12 处）与 `#[allow(...)]`（26 处，生产 23）全量核销清单

- **生产逃生口（12 处，目标归 0）**：
  - `render/passes/ibl/environment.rs:1219`（`panic!`）→ `13.5` 靠 `IblGpu` 字段 Drop 序编译期根除；
  - `render/passes/post/exposure.rs:329`（`.expect()`）、`color_scope.rs:397`（`.expect()`）→ `13.7` 改 `?` 与 `array::from_fn`；
  - `driver/assets/bcn.rs:206`（`unreachable!`）、`bcn_cache.rs:112, 116-119`（5× `.expect("4B")`）→ `13.8` 改封闭 `BcnEncoder` 与 `common::bytes` 小端读取；
  - `remote/census/frame_dump.rs:66` 与 `render/passes/ray_tracing/ray_tracing_port.rs:212`（2× `.expect("写内存缓冲不失败")`）→ `13.1` 下沉 `common::ppm`，`13.2`/`13.10` 接入；
  - `render/passes/gi/passes/scheduler.rs:376`（`unreachable!`）→ `13.11` 合并 `Option` 链消除；
  - *(另核查出 5 处裸 `world.resource_mut` 运行期潜在 panic：`object_ops.rs:151, 208`、`transform_edit.rs:64`、`test_entities.rs:96, 109, 132` → `13.8` 全改 `get_resource_mut`，及 2 处 BRP `slot` 越界索引 panic：`ssao_port.rs:103, 163`、`reflection_port.rs:228` → `13.6` 补界检查。)*
- **生产 `#[allow(...)]`（23 处）处置**：
  - 6 处 `core/device/{one_shot_readback,buffer/form/*}` `dead_code` + 1 处 `core/record/compute.rs:168` `too_many_arguments` → `13.1` 清零；
  - 1 处 `resident/tables/light_record.rs:66` `too_many_arguments` → `13.2` 清零；
  - 3 处 `reflection/{frame_draw,ssr_pass}` + `prepare/reflection.rs` `too_many_arguments` → `13.6` 清零；
  - 2 处 `post/color_grading.rs:396, 470` `dead_code` → `13.7` 收进 `#[cfg(test)]`；
  - 1 处 `scene/interaction/camera_control.rs:107` `too_many_arguments` → `13.8` 清零；
  - 1 处 `render/frame/record_frame.rs:72` `unsafe_op_in_unsafe_fn` → `13.9` 局部 `unsafe {}` 块清零；
  - 6 处 GI/Shadow（`volume.rs` 3× `dead_code`、`gi/passes/{debug_view,screen_chain}` 2× `too_many_arguments`、`shadow/passes/depth_pass.rs` 1× `unsafe_op_in_unsafe_fn`）→ `13.11` 收口清零；
  - 1 处白名单保留：`lib.rs:49` `rustdoc::private_intra_doc_links`（支持 `cargo doc --document-private-items`）。

### 3.3 UI vs BRP 参数真源对齐现状矩阵（`13.5`～`13.10` 协同闭环）

| 功能域 | 现役对齐状态 | 真源建设归属 | UI 接入归属 |
|---|---|---|---|
| Camera / SSAO | ✅ 已对齐（`camera_motion.rs` / `ssao_settings.rs`） | 保持 | `13.10` 保持 |
| GI / DirectLight | 🟡 基本对齐（GI `light_samples` 0 vs 1 小偏差、IBL 强度与太阳仰角/照度未导出常量） | `13.5` / `13.8` / `13.11` | `13.10` |
| Sky / SSR / Post(Bloom+Exposure+ColorGrading+TOD+AutoWB) / RayTracing / Shading | ❌ **未对齐或严重漂移**（SSR 5/7 滑杆漂移、Sky 14 滑杆全硬编码+缺 km 解析、TOD 绝对 K vs 偏移 K 破默认、`PostPage`/`ColorPage` 双份漂移、`Shading` 缺 3 档） | `13.2` / `13.5` / `13.6` / `13.7` / `13.9` | `13.10` |
| Shadow | ⚪ `SHADOW_PARAM_RANGES` 已在 `12.4` 建成，待 12.4.5 接完 | 归 `12.4` | `13.10` 复核对齐 |

### 3.4 GI（12.3）与 Shadow（12.4）标杆模板与必须守住的跨模块接缝

- **全仓对齐标杆**：以 `passes/gi/` 终态（四层目录 + `<Feature>Stage`/`<Feature>Gpu` + `<Feature>Gpu::prepare(<Feature>PrepareContext)` + `resources/pipelines.rs` + `on_submitted` + `on_slot_ready` + `render/mod.rs` ≤10 出口 + 单文件 `<600` 行）为统一结构标准。
- **跨模块接缝清单（重构其他模块时必须同步维护）**：
  1. `BufferRole::ShadowCounts` 同时被 `gi/resources/table.rs:230` 与 `shadow/resources/buffers.rs:66` 使用（若改名须同步）；
  2. `gi/port/estimate_probe.rs:45-62, 136-148, 194` 硬编码读取 `FrameUniforms` 6 处偏移（`13.2` 提供类型化 `unpack_frame_uniforms` 时一并替换）；
  3. `gi/resources/table_schema.rs:64-70` 静态断言锁定 `LIGHT_STORE_CAPACITY == 256`、`LIGHT_RECORD_SIZE == 64`；
  4. `gi` 消费 `IBL_SET_DESC`/`GBUFFER_SAMPLED_SET_DESC`/`RAY_TRACING_SET_DESC`/`smaa::LDR_FORMAT`/`LightClusterTable`；`shadow` 消费 `visibility::cull::{frustum_planes,aabb_visible}` 与 `lighting::composite_pipeline`；
  5. `13.11` 仅清理 GI/Shadow 自身极少数卫生残余（1 处 `unreachable!`、6 处 `#[allow]`、8 处冗余 `#[derive(Resource)]`、废除 `ScreenOnly` 死字段与 8 个未使用 WGSL 函数、`patch_view` 视图 9 与 `estimation` 对齐、`144B→160B` 等过期注释、`shadow` `MASK_COMMAND_CAPACITY` 夹紧与 `counts_readback` 屏障），绝不改写 12.3/12.4 算法。

---

## 4. 全量阅读覆盖确认（零遗漏）

本次诊断按 11 个严格互不重叠的分片完成 100% 逐文件通读：
- **Slice 1**（`common` + `render/core` + `render/registry` + 5 底座 WGSL）：64 `.rs` + 5 `.wgsl`
- **Slice 2**（`render/resident` + `render/ray_tracing` + `passes/ray_tracing` + 4 RT WGSL）：20 `.rs` + 4 `.wgsl`
- **Slice 3**（`render/mod.rs` + `render/frame` + `render/stats` + `driver` 编排/生命周期/视图/诊断/prepare）：45 `.rs`
- **Slice 4**（`driver/assets` + `driver/upload` + `driver/drawlist` + `scene/content` + `scene/mechanism/assets`）：29 `.rs`
- **Slice 5**（`scene/mechanism/{editing,generation,host,interaction}`）：21 `.rs`（与 Slice 4 合计 `scene/` 35 `.rs`）
- **Slice 6**（`passes/mod.rs` + `passes/{visibility,gbuffer,lighting,transparent}` + 15 WGSL）：24 `.rs` + 15 `.wgsl`
- **Slice 7**（`passes/{sky,ibl,ssao,reflection}` + 16 WGSL）：21 `.rs` + 16 `.wgsl`
- **Slice 8**（`passes/{post,overlay}` + 13 WGSL）：15 `.rs` + 13 `.wgsl`
- **Slice 9a**（`overlay/` 全量）：27 `.rs`
- **Slice 9b**（`remote/` 全量）：35 `.rs`
- **Slice 10**（`passes/gi` + `passes/shadow` 标杆与残余复核 + 31 WGSL）：48 `.rs` + 31 `.wgsl`
- **顶层入口与构建**：`lib.rs`、`main.rs`、`Cargo.toml`、`build.rs`、`ash_macros/src/lib.rs`、`examples/official_reference.rs`

合计：`ash_renderer/src/` **351 / 351 `.rs`** + `ash_renderer/shaders/` **84 / 84 `.wgsl`** + 4 个构建/宏/对照文件，**100% 全覆盖，零跳过**。
