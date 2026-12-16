# SCGI 专题（表面缓存全局光照）

这套专题指南专门讲 **`ash_renderer` 里现行 SCGI v2 的完整实现**，帮你在打开源码前先把整条流水线理顺：每个阶段在解决什么问题、数据怎么一层层往下流、真要改代码时该去哪找对应的 Rust 和 WGSL 文件。

SCGI 的全称是 **Surface Cache Global Illumination（表面缓存全局光照）**。它的思路很直接：场景里反复弹射的间接光不需要每个屏幕像素都重新打光线去算，而是提前算好、缓存在世界空间的立体格子里；每一帧渲染屏幕时，像素只要轻量化地去查表、去噪并融进主画面就行。

**读这套专题只要先记住一句话：所有间接光照状态都保存在世界空间的表面缓存里，屏幕每帧只是读取这份缓存的窗口。** 相机移动时不会把算好的缓存推倒重来，而是通过环形滚动原地复用旧数据、只回收滑出视野边界的格子，再配合按优先级轮转估算和 1/4 分辨率时域稳像，让新露出来的表面平顺接上。

## 建议阅读顺序

先读第 1 篇建立整帧流水线的全局画面，再按 `02 → 06` 顺着数据流动的方向往后看：先有世界空间格子，再有管理槽位的缓存池，接着算间接光照和做世界空间滤波，最后经由屏幕消费链融进主画面，并通过调试视图和画质档位做控制与排查。

| 顺序 | 文档 | 读完能搞懂什么 |
|---|---|---|
| 1 | [01-全景与数据流](01-全景与数据流.md) | SCGI 一帧里有哪些计算阶段、排在主渲染管线哪一步、GPU 自己决定线程数的间接派发怎么工作、5 段 GPU 计时怎么划界、显存怎么分工 |
| 2 | [02-Volume与cell格子系统](02-Volume与cell格子系统.md) | 多层嵌套级联网格和 16 个方向桶怎么给表面编址、户外大场景怎么自动扩到 256–512 m、为什么相机移动不用搬运缓存数据、外缘 10% 淡出怎么做 |
| 3 | [03-patch池与生命周期](03-patch池与生命周期.md) | 65,536 个缓存槽位怎么分配、整理和淘汰、活跃列表怎么消灭满池空转、新露出表面怎么通过历史校验防止闪黑和拖影 |
| 4 | [04-辐照度估计](04-辐照度估计.md) | 余弦加权半球采样和零振铃一阶球谐怎么守恒 `E = πL`、天空/太阳阴影/点聚光/自发光四路光线怎么算、怎么同时做到稳态不闪烁和开关灯几帧跟上 |
| 5 | [05-屏幕消费链](05-屏幕消费链.md) | 1/4 几何引导图如何省下大量反投影计算、全彩 3×RGBA8 方向光照怎么编码、时域稳像与多遍双边去噪的顺序讲究、全分辨率上采样与间接高光遮蔽怎么融合 |
| 6 | [06-调试视图与质量档](06-调试视图与质量档.md) | 17 个只读调试视图分别用来查什么、四档画质怎么权衡速度与画质、实测耗时参考，以及 7 个远程接口和 egui 面板的控制方式 |

## 源码地图

下面所有路径都相对于 `ash_renderer/`。GI 主模块位于 `src/render/passes/gi/`，按 **配置（`config/`）→ 资源（`resources/`）→ 执行（`passes/`）→ 控制面（`port/`）** 四层拆开，每个文件都控制在 600 行以内；对外门面 `src/render/mod.rs` 只向渲染层以外导出 10 个 GI 公共符号，避免内部细节四处泄漏。

### Rust 模块分布

| 层次 | 文件路径（相对 `ash_renderer/`） | 主要职责 |
|---|---|---|
| 自治入口 | `src/render/passes/gi/mod.rs` | GI 模块总声明与四层对外出口 |
| 自治入口 | `src/render/passes/gi/gi_gpu.rs` | `GiStage` / `GiGpu` 生命周期管理、户外自适应扩界 `maybe_adapt_volume`、面板统计快照 `ui_snapshot` |
| 配置层 | `src/render/passes/gi/config/settings.rs` | `GiSettings` 运行设置与唯一参数合法范围表 `GI_PARAM_RANGES` |
| 配置层 | `src/render/passes/gi/config/quality.rs` | `GiQuality` 四档画质画像（Low / Medium / High / Ultra / Custom）及参数反查 |
| 配置层 | `src/render/passes/gi/config/gate.rs` | 静态收敛冻结状态机、环境与设置指纹、环境变量回退开关 |
| 配置层 | `src/render/passes/gi/config/volume.rs` | 级联体积、体素坐标与环形滚动的 CPU 镜像公式及户外自动级联算法 |
| 资源层 | `src/render/passes/gi/resources/table_schema.rs` | 20 个缓冲绑定契约、计数器下标、显存统计结构与 `GiSetLayout` |
| 资源层 | `src/render/passes/gi/resources/table.rs` | `SurfaceCacheTable`：全部 `DEVICE_LOCAL` 大表与 160 B 异步统计读回环 |
| 资源层 | `src/render/passes/gi/resources/uniforms.rs` | GI 帧参数 UBO 及 patch 记录结构体的类型化打包与解包 |
| 资源层 | `src/render/passes/gi/resources/targets.rs` | `ScgiTargets`：17 绑定 1/4 屏目标、双缓冲全分辨率输出与 16 组预烘焙静态路由 |
| 资源层 | `src/render/passes/gi/resources/targets_io.rs` | SCGI 贴图创建、视图创建与探针回读辅助 |
| 资源层 | `src/render/passes/gi/resources/pipelines.rs` | 全部 GI 计算管线、调试覆盖/方片全屏管线与体素线框图形管线 |
| 执行层 | `src/render/passes/gi/passes/scheduler.rs` | 帧级调度入口 `prepare_gi_frame`：尺寸对齐、冻结门控、光照响应窗口、预算与录制束组装 |
| 执行层 | `src/render/passes/gi/passes/frame_draw.rs` | 整段 GI 命令录制、GPU 计数清零、间接派发与帧末 160 B 回读拷贝 |
| 执行层 | `src/render/passes/gi/passes/world_prep.rs` | 滚动释放与 1/4 屏播种的派发参数打包与录制 |
| 执行层 | `src/render/passes/gi/passes/emissive.rs` | 自发光三角形分块规划/构建与光源采样清单的录制 |
| 执行层 | `src/render/passes/gi/passes/estimation.rs` | 辐射估计、多跳分配录制及统一射线预算规划 `plan_estimation_budget` |
| 执行层 | `src/render/passes/gi/passes/world_filter.rs` | 世界空间滤波与可选后置时域滤波的录制 |
| 执行层 | `src/render/passes/gi/passes/screen_chain.rs` | 1/4 屏五步消费链（引导 → 查表 → 时域稳像 → 去噪 → 上采样）组装与录制 |
| 执行层 | `src/render/passes/gi/passes/debug_view.rs` | 17 个调试视图覆盖图、方片与体素线框的录制 |
| 控制面 | `src/render/passes/gi/port/commands.rs` | `gi_set` 参数范围校验、档位同步与关闭状态下的网格重建 |
| 控制面 | `src/render/passes/gi/port/stats.rs` | `gi_stats`、`scgi_stats`、`scgi_low_probe` 状态与稀疏统计读取 |
| 控制面 | `src/render/passes/gi/port/census.rs` | `gi_census` 双向表一致性与体素归属抽查 |
| 控制面 | `src/render/passes/gi/port/estimate_probe.rs` | `gi_estimate_probe` 单条 patch 辐照度与多跳状态核对 |
| 外围接入 | `src/render/core/math/octahedral.rs` | 八面体球面到平面映射与 16 方向桶正交旋转的 CPU 镜像 |
| 外围接入 | `src/remote/features/gi.rs` | 7 个 BRP 远程接口协议壳（含 `gi_dump` 导出 LDR 调试帧） |
| 外围接入 | `src/overlay/tool_window/gi.rs` | egui「全局光照（IBL / GI）」调试面板 |

### 公共着色器片段（`shaders/common/`）

| 着色器路径（相对 `ash_renderer/`） | 主要职责 |
|---|---|
| `shaders/common/gi_cell.wgsl` | 级联体积、体素编址、深度反投影与平面法线重建等基础算法 |
| `shaders/common/gi_lookup.wgsl` | 级联边界抖动解析、外缘 10% 淡出、1/4 子像素映射与只读查表 |
| `shaders/common/gi_ring.wgsl` | 环形缓存池槽位追加与回绕读写辅助 |
| `shaders/common/gi_sampling.wgsl` | 低差异序列（R2）、余弦加权半球采样、零振铃球谐投影与 MIS 权重 |
| `shaders/common/gi_compression.wgsl` | 全彩 3×RGBA8 L1 方向比值编解码与几何双边权重函数 |
| `shaders/common/gi_bounce.wgsl` | 离屏多跳分配请求结构与每帧上限常量 |
| `shaders/common/gi_emissive.wgsl` | 自发光三角形记录结构与分块常量 |
| `shaders/common/gi_light_sample.wgsl` | 点光与聚光灯间接采样清单记录结构 |
| `shaders/common/octahedral.wgsl` | 八面体正交旋转矩阵与 16 方向桶映射（与 Rust 侧逐位一致） |
| `shaders/common/raytracing_alpha.wgsl` | 支持 `MASK` 镂空材质（树冠、栅栏）透明裁切的光线求交封装 |

### GI 计算、调试与合成着色器（`shaders/scene/`）

| 阶段 | 着色器路径（相对 `ash_renderer/`） | 主要职责 |
|---|---|---|
| 世界准备 | `shaders/scene/gi/scrolling.wgsl` | 相机移动时校验并释放滑出级联边界的格子 |
| 世界准备 | `shaders/scene/gi/defrag.wgsl` | 分波三阶段压紧缓存池空洞，清理过期旧槽 |
| 世界准备 | `shaders/scene/gi/eviction.wgsl` | 按心跳回收过期槽、把存活槽压入紧凑活跃表并填好间接派发参数 |
| 世界准备 | `shaders/scene/gi/patch_alloc.wgsl` | 1/4 屏轮转播种新槽，并用反遮挡历史校验写入初始种子 |
| 世界准备 | `shaders/scene/gi/emissive_plan.wgsl` | 事件驱动统计自发光网格分块，顺带记录改动对象的脏包围球 |
| 世界准备 | `shaders/scene/gi/emissive_build.wgsl` | 按三角形并行展开自发光表，预剔除黑面和零面积退化面 |
| 世界准备 | `shaders/scene/gi/light_sampling.wgsl` | 按点光球面与聚光外锥立体角生成间接光源采样清单 |
| 辐射估计 | `shaders/scene/gi/estimation.wgsl` | 硬件光追多跳辐照度求解、单层时域混合与优先级主动轮转 |
| 辐射估计 | `shaders/scene/gi/bounce_alloc.wgsl` | 消费估计阶段提交的请求，为离屏一跳/二跳表面补充 patch |
| 世界滤波 | `shaders/scene/gi/spatial_filter.wgsl` | 同级联切平面几何感知空间滤波，压噪且不跨墙漏光 |
| 世界滤波 | `shaders/scene/gi/temporal_filter.wgsl` | 可选世界侧后置时域滤波（默认关闭，仅保留手动对比） |
| 屏幕消费 | `shaders/scene/gi/screen_guide.wgsl` | 1/4 屏几何引导图预计算（世界坐标、深度与稳定平面法线） |
| 屏幕消费 | `shaders/scene/gi/screen_gather.wgsl` | 1/4 屏查表、切平面蓝噪声微抖动与全彩 L1 编码输出 |
| 屏幕消费 | `shaders/scene/gi/screen_temporal.wgsl` | 1/4 屏 SVGF-lite 重投影与 3×3 邻域 `3.0σ` 方差钳位稳像 |
| 屏幕消费 | `shaders/scene/gi/denoise.wgsl` | 1/4 屏 À-Trous 多遍双边去噪（步长 `1 / 2 / 4 / 4`） |
| 屏幕消费 | `shaders/scene/gi/upsample.wgsl` | 全分辨率双边上采样、全彩 L1 法线求值与锐边最近前景兜底 |
| 调试视图 | `shaders/scene/gi/patch_view.wgsl` | 覆盖图（`fs_cover`）与表面小方片（`vs_marker` / `fs_marker`） |
| 调试视图 | `shaders/scene/gi/voxel_wire.wgsl` | 世界空间体素格子线框叠加绘制 |
| 最终合成 | `shaders/scene/gbuffer/gbuffer_composite.wgsl` | 用 SCGI 替换 IBL 漫反射，并叠加 `gi_intensity`、微表面 AO 与间接高光遮蔽 |

## 延伸阅读

- 参考背景与替换边界：[Unity SCGI 实现](../光照与材质/Unity%20SCGI%20实现.md)、[SCGI 间接光注入端](../光照与材质/SCGI间接光注入端.md)。
- 施工导读与压测记录：[SCGI 全局光照功能流程导读](../../开发步骤/12-架构解耦与体验性能优化/12.3-SCGI全量优化/SCGI全局光照功能流程导读.md)、[12.3.8 判定线核销与压测报告](../../开发步骤/12-架构解耦与体验性能优化/12.3-SCGI全量优化/12.3.8-判定线核销与压测报告.md)。
