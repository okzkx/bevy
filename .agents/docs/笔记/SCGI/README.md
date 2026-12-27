# SCGI 专题（表面缓存全局光照）

这套专题指南专门讲 **`ash_renderer` 里现行 SCGI 的完整实现**，帮你在打开源码前先把整条流水线理顺：每个阶段在解决什么问题、数据怎么一层层往下流、真要改代码时该去哪找对应的 Rust 和 WGSL 文件。

SCGI 的全称是 **Surface Cache Global Illumination（表面缓存全局光照）**。它的思路很直接：场景里反复弹射的间接光不需要每个屏幕像素都重新打光线去算，而是提前算好、缓存在世界空间的立体格子里；每一帧渲染屏幕时，像素只要轻量化地去查表、去噪并融进主画面就行。

**读这套专题只要先记住一句话：所有间接光照状态都保存在世界空间的表面缓存里，屏幕每帧只是读取这份缓存的窗口。** 相机移动时不会把算好的缓存推倒重来，而是通过环形滚动原地复用旧数据、只回收滑出视野边界的格子，再配合按优先级轮转估算和 1/4 分辨率时域稳像，让新露出来的表面平顺接上。

## 建议阅读顺序

先读第 1 篇建立整帧流水线的全局画面，再按 `02 → 06` 顺着数据流动的方向往后看：先有世界空间格子，再有管理槽位的缓存池，接着算间接光照和做世界空间滤波，最后经由屏幕消费链融进主画面，并通过调试视图和画质档位做控制与排查。

| 顺序 | 文档 | 读完能搞懂什么 |
|---|---|---|
| 1 | [01-全景与数据流](01-全景与数据流.md) | SCGI 一帧里有哪些计算阶段、排在主渲染管线哪一步、GPU 自己决定线程数的间接派发怎么工作、5 段 GPU 计时怎么划界、显存怎么分工 |
| 2 | [02-Volume与cell格子系统](02-Volume与cell格子系统.md) | 多层嵌套级联网格和 16 个方向桶怎么给表面编址、紧凑室内与户外大场景怎么自适应体素与级联、为什么相机移动不用搬运缓存数据、外缘 10% 淡出怎么做 |
| 3 | [03-patch池与生命周期](03-patch池与生命周期.md) | 65,536 个缓存槽位怎么分配、整理和淘汰、活跃列表怎么消灭满池空转、新露出表面怎么通过历史校验防止闪黑和拖影 |
| 4 | [04-辐照度估计](04-辐照度估计.md) | 均匀半球采样和标准 Ramamoorthi 一阶球谐怎么守恒 `E = πL`、天空/太阳阴影/局部光 RIS/自发光功率 CDF 四路光线怎么算、怎么同时做到稳态不闪烁和开关灯快速收敛 |
| 5 | [05-屏幕消费链](05-屏幕消费链.md) | 全分辨率 9-tap 几何平法线与 1/4 引导图如何省下大量反投影计算、切平面与法线锥抖动查表、时域稳像与多遍双边去噪的顺序讲究、全分辨率上采样与逐像素天空开放度高光遮蔽怎么融合 |
| 6 | [06-调试视图与质量档](06-调试视图与质量档.md) | 17 个只读调试视图分别用来查什么、四档画质怎么权衡速度与画质、实测耗时参考，以及远程 BRP 接口与外置编辑器（Ash Editor）的控制方式 |

## 源码地图

下面所有路径都相对于 `ash_renderer/`。GI 主模块位于独立特性包 `crates/ash_render_features/src/gi/`，按 **配置（`config/`）→ 资源（`resources/`）→ 执行（`passes/`）→ 控制面（`port/`）** 四层拆开，通过 `GiFeature`（`FeatureTier::Feature`）挂入渲染器两处独立通道（`PreLighting` 主通道 + `AfterPostLdr` 调试视图通道）；每个生产源码文件严格控制在 700 行以内。

### Rust 模块分布

| 层次 | 文件路径（相对 `ash_renderer/`） | 主要职责 |
|---|---|---|
| 自治入口 | `crates/ash_render_features/src/gi/mod.rs` | GI 模块总声明、23 条管线与 3 组描述符集布局清单 |
| 自治入口 | `crates/ash_render_features/src/gi/gi_feature.rs` | `GiFeature` 独立特性管家（双通道编排、`FrameBlackboard` 发布、冻结态保活与自适应配置回写） |
| 自治入口 | `crates/ash_render_features/src/gi/gi_gpu.rs` | `GiStage` / `GiGpu` 两阶段目标与管线装配、场景自适应 `maybe_adapt_volume` |
| 配置层 | `crates/ash_render_features/src/gi/config/settings.rs` | `GiSettings` 运行设置与唯一参数合法范围表 `GI_PARAM_RANGES` |
| 配置层 | `crates/ash_render_features/src/gi/config/quality.rs` | `GiQuality` 四档画质画像（Low / Medium / High / Ultra / Custom，含 High `res=48` / Ultra `res=64`） |
| 配置层 | `crates/ash_render_features/src/gi/config/gate.rs` | 静态收敛冻结状态机 `step_gi_gate`、连续响应状态机 `GiResponseState`、环境与 24 槽设置指纹 |
| 配置层 | `crates/ash_render_features/src/gi/config/volume.rs` | 级联体积、9-tap 平法线、C⁰/C¹ 高空焦点保护与环形滚动 CPU 镜像公式 |
| 资源层 | `crates/ash_render_features/src/gi/resources/table_schema.rs` | 21 个缓冲绑定契约（b0..b20）、计数器槽位、`SubmittedGiFrame` 冻结保活解析与显存统计 |
| 资源层 | `crates/ash_render_features/src/gi/resources/table.rs` | `SurfaceCacheTable`：全部 `DEVICE_LOCAL` 大表、复用光源上传缓冲与 160 B 异步统计读回环 |
| 资源层 | `crates/ash_render_features/src/gi/resources/uniforms.rs` | 320 B `GiUniforms` 及 patch 记录结构体的类型化打包与解包 |
| 资源层 | `crates/ash_render_features/src/gi/resources/targets.rs` | `ScgiTargets`：20 绑定 1/4 屏目标、全分辨率 9-tap 平法线与双缓冲辐照度/天空开放度输出及 16 组预烘焙静态路由 |
| 资源层 | `crates/ash_render_features/src/gi/resources/targets_io.rs` | SCGI 贴图/视图创建与只读探针回读辅助 |
| 资源层 | `crates/ash_render_features/src/gi/resources/pipelines.rs` | 全部 23 条 GI 计算/全屏/体素线框管线配方与 push 字节长度真源 |
| 执行层 | `crates/ash_render_features/src/gi/passes/scheduler.rs` | 帧级调度入口 `prepare_gi_frame`：尺寸对齐、门控推进、动态射线预算与录制束组装 |
| 执行层 | `crates/ash_render_features/src/gi/passes/frame_draw.rs` | 整段 GI 命令录制、跨帧 WAR 屏障与清零、间接派发与帧末 160 B 异步回读拷贝 |
| 执行层 | `crates/ash_render_features/src/gi/passes/gi_main_pass.rs` | `PreLighting` 阶段独立主通道适配器 |
| 执行层 | `crates/ash_render_features/src/gi/passes/gi_debug_view_pass.rs` | `AfterPostLdr` 阶段独立调试视图通道适配器 |
| 执行层 | `crates/ash_render_features/src/gi/passes/world_prep.rs` | 滚动释放、全分辨率 9-tap 平法线与 1/4 屏播种派发打包与录制 |
| 执行层 | `crates/ash_render_features/src/gi/passes/emissive.rs` | 自发光三角形分块规划、并行展开、两级前缀和 CDF 与光源采样清单录制 |
| 执行层 | `crates/ash_render_features/src/gi/passes/estimation.rs` | 辐射估计、多跳分配录制与按活跃光源通道动态预算规划 `plan_estimation_budget` |
| 执行层 | `crates/ash_render_features/src/gi/passes/world_filter.rs` | 世界侧对称 8 邻空间滤波与可选后置时域滤波录制 |
| 执行层 | `crates/ash_render_features/src/gi/passes/screen_chain.rs` | 1/4 屏五步消费链（引导 → 抖动查表 → 时域稳像 → À-Trous 去噪 → 全分辨率双边上采样） |
| 执行层 | `crates/ash_render_features/src/gi/passes/debug_view.rs` | 17 个调试视图覆盖图、方片与体素线框录制 |
| 控制面 | `crates/ash_render_features/src/gi/port/commands.rs` | `gi_set` 原子校验、档位同步、关态规格重建与全局复用的 `settings_json` |
| 控制面 | `crates/ash_render_features/src/gi/port/stats.rs` | `gi_stats`、`scgi_stats`、`scgi_low_probe`（含物理还原 `l1_decoded` 与冻结态保活） |
| 控制面 | `crates/ash_render_features/src/gi/port/census.rs` | `gi_census` 双向表一致性与 Chebyshev 半体素归属抽查（冻结态可用） |
| 控制面 | `crates/ash_render_features/src/gi/port/estimate_probe.rs` | `gi_estimate_probe` 单点辐照度、着色法线求值与粗级回退核对（冻结态可用） |
| 外围接入 | `crates/ash_render_core/src/core/math/octahedral.rs` | 八面体球面映射与 16 方向桶正交旋转 CPU 镜像 |
| 外围接入 | `crates/ash_remote/src/features/gi.rs` | 7 个 BRP 远程接口协议壳（含 `gi_dump` 导出 LDR 调试帧） |

### 公共着色器片段（`shaders/common/`）

| 着色器路径（相对 `ash_renderer/`） | 主要职责 |
|---|---|
| `shaders/common/gi/cell.wgsl` | 级联体积、体素编址、Gautron 位置微扰与 320 B `GiUniforms` 跨端结构定义 |
| `shaders/common/gi/lookup.wgsl` | 级联边界抖动解析、外缘 10% 淡出、1/4 子像素映射与只读查表 |
| `shaders/common/gi/ring.wgsl` | 环形缓存池槽位追加与回绕读写辅助 |
| `shaders/common/gi/sampling.wgsl` | R2 连续序列、8×8×8 3D 蓝噪声空间相位、均匀半球采样、标准 Ramamoorthi SH 投影与 MIS 权重 |
| `shaders/common/gi/compression.wgsl` | 全彩 3×RGBA8 L1 编解码（128/255 精确零点）与高斯平方双边几何权重 |
| `shaders/common/gi/debug.wgsl` | 17 个调试视图统一映射、`INVALID_PATCH` 暗底拦截与伪彩色条 |
| `shaders/common/gi/bounce.wgsl` | 离屏多跳分配请求结构与 1024 条单帧容量契约 |
| `shaders/common/gi/emissive.wgsl` | 自发光三角形记录、u23 位打包、保色削顶与两级 CDF 常量 |
| `shaders/common/gi/light_sample.wgsl` | 点光与聚光灯间接采样清单记录结构 |
| `shaders/common/core/octahedral.wgsl` | 八面体正交旋转矩阵与 16 方向桶映射（与 Rust 侧逐位一致） |
| `shaders/common/ray_tracing/raytracing_alpha.wgsl` | 支持 `MASK` 镂空材质透明裁切与细网防糊 Mip 采样的光线求交封装 |

### GI 计算、调试与合成着色器（`shaders/scene/`）

| 阶段 | 着色器路径（相对 `ash_renderer/`） | 主要职责 |
|---|---|---|
| 世界准备 | `shaders/scene/gi/cache/scrolling.wgsl` | 相机移动时几何自校验并释放滑出级联边界的格子 |
| 世界准备 | `shaders/scene/gi/cache/defrag.wgsl` | 256 元 workgroup Blelloch 独占前缀和分波压紧缓存池空洞（零空洞 0 搬移） |
| 世界准备 | `shaders/scene/gi/cache/eviction.wgsl` | 按心跳回收过期槽、自适应相对方差收敛统计、压入紧凑活跃表并填好间接派发参数 |
| 世界准备 | `shaders/scene/gi/screen/flat_normal_resolve.wgsl` | 全分辨率 9-tap 二阶 NDC 外推几何平法线独立 Pass（供播种/引导/上采样/调试共用） |
| 世界准备 | `shaders/scene/gi/cache/patch_alloc.wgsl` | 1/4 屏 Kensler 随机置换播种、级联交界蓝噪声概率播种、历史种子与 `sky_open` 初始化 |
| 世界准备 | `shaders/scene/gi/estimate/emissive_plan.wgsl` | 事件驱动扫描在场自发光网格切分 64-tri 块（非自发光物体移动零重建） |
| 世界准备 | `shaders/scene/gi/estimate/emissive_build.wgsl` | 按三角形并行展开自发光表，单面剔背、精确重心 UV 采样与保色削顶 |
| 世界准备 | `shaders/scene/gi/estimate/emissive_cdf.wgsl` | 三遍两级 Kahan 前缀和构建自发光功率重要性采样 CDF |
| 世界准备 | `shaders/scene/gi/estimate/light_sampling.wgsl` | 多灯无偏轮转生成点/聚光间接光源采样清单（单面剔背） |
| 辐射估计 | `shaders/scene/gi/estimate/estimation.wgsl` | 硬件光追多跳辐照度求解、局部光 RIS 重采样、自发光功率 NEE/MIS、Welford 方差与几何天空开放度 |
| 辐射估计 | `shaders/scene/gi/cache/bounce_alloc.wgsl` | 消费估计阶段请求，仅对 `rank <= 1` 离屏表面补槽，阻断多跳膨胀 |
| 世界滤波 | `shaders/scene/gi/filter/spatial_filter.wgsl` | 沿真实 `radius_cells` 对称 8 邻切平面滤波（支持 `cascade + 1` 越界回退与缓曲面跨桶试探） |
| 世界滤波 | `shaders/scene/gi/filter/temporal_filter.wgsl` | 可选世界侧后置时域滤波（32-bit 帧戳验证，0.65～0.92 权重，默认关闭） |
| 屏幕消费 | `shaders/scene/gi/screen/screen_guide.wgsl` | 1/4 屏固定 `(1,1)` 几何引导图预计算（FP32 世界位置+深度 / 9-tap 平法线） |
| 屏幕消费 | `shaders/scene/gi/screen/screen_gather.wgsl` | 1/4 屏切平面蓝噪声圆盘 + 法线锥抖动查表、`rank == 0` 过滤与全彩 L1 + `sky_open` 编码 |
| 屏幕消费 | `shaders/scene/gi/screen/screen_temporal.wgsl` | 1/4 屏 SVGF-lite 重投影与 3×3 同表面邻域 `1.5σ` 方差钳位稳像 |
| 屏幕消费 | `shaders/scene/gi/screen/denoise.wgsl` | 1/4 屏 À-Trous 多遍双边去噪（步长 `1 / 2 / 2 / 3`、紧凑 `[1.0, 0.5, 0.25]` 核） |
| 屏幕消费 | `shaders/scene/gi/screen/upsample.wgsl` | 全分辨率 3×3 LDS 共享内存双边上采样、全彩 L1 法线求值与全分辨率 `scgi_sky_open` 输出 |
| 调试视图 | `shaders/scene/gi/debug/patch_view.wgsl` | 17 路覆盖图（`fs_cover`，含视图 10/13/14 `NaN/Inf` 显式告警与视图 13 滤波世界辐照度）与表面方片 |
| 调试视图 | `shaders/scene/gi/debug/voxel_wire.wgsl` | 世界空间体素格子线框叠加绘制 |
| 最终合成 | `shaders/scene/lighting/gbuffer_composite.wgsl` | `(1 - f_env)` 能量守恒漫反射替换、微表面 AO、逐像素 `scgi_sky_open` 高光遮蔽与无 IBL 室内基底 |
| 透明前向 | `shaders/scene/transparent/transparent_forward.wgsl` | 透明物体只读接入 `GI_SET_DESC`（set6）表面缓存与 `(1 - f_env)` 漫反射替换 |

## 延伸阅读

- 参考背景与替换边界：[Unity SCGI 实现](../光照与材质/Unity%20SCGI%20实现.md)、[SCGI 间接光注入端](../光照与材质/SCGI间接光注入端.md)。
- 逐行对照审计与五段优化总账：[SCGI 与 Unity URP 逐行对照审计与优化方案](../../审查与复盘/SCGI与Unity-URP逐行对照审计与优化方案.md)。
- 步骤 17 五段优化计划与验收总结：[步骤 17 README](../../../steps/17-SCGI与阴影渲染缺陷专项优化/README.md)。
