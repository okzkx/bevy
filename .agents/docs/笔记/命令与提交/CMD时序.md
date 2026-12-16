# 整帧命令执行时序表（ash_renderer）

想排查一帧里某个资源为什么读到脏数据、某道屏障能不能删掉，或者哪几段能在 GPU 上重叠执行，光看单个模块的代码很难拼出全貌。这篇笔记把 `ash_renderer` 里 `FramePool::record_frame`（`ash_renderer/src/render/frame/record_frame.rs`）一帧录进命令缓冲的所有关键步骤，按实际录制顺序整理成一张可对照的时序表。

**整帧命令按固定顺序录进同一条命令缓冲，段内与段间的数据交接由显式屏障完成，而跨帧复用与跨队列等待则由帧槽栅栏（fence）和提交级信号量（semaphore）兜底。**

## 读表前先认清三个基本概念

- **三类命令**：表里的每一行对应一段连续录制单元，里面拆成三类内容——**动作命令**（`draw`、`dispatch`、`fill_buffer`、`copy_buffer`，会真正在 GPU 上执行）、**同步命令**（布局屏障和内存屏障，负责先后顺序和缓存可见性）、**状态绑定**（`bind_pipeline`、`bind_descriptor_sets`、视口/裁剪等，只在录制时写入动作命令参数，不占 GPU 执行事件）。
- **交接屏障（`Handoff`）**：`ash_renderer/src/render/core/record/compute.rs` 在每次计算 `dispatch` 录完后自动追加的全局内存屏障，负责把这次计算写入的数据安全交给下一个读取方。
- **帧槽与帧槽环**：程序同时允许两帧在 GPU 上“在飞”（CPU 已经提交、GPU 还没执行完），每一帧独占一套私有资源，称为一个**帧槽**；按帧槽轮流写入的缓冲称为**帧槽环**，保证 CPU 写下一帧时不会覆盖 GPU 正在读的那一份。

## 整帧录制骨架

按 `record_frame_steps` 的现行录制顺序，整帧分成九大主段（④ 与 ⑤ 之间包含 GI / SSAO / 屏幕阴影三个子段）：

- **① 进场**：打开命令缓冲、重置 GPU 计时池、7 张独立图像合批进场布局切换、透明层缓冲 GPU 预填；
- **② compute 前置**：IBL 环境光烘焙 → 光线追踪 TLAS 与调试图 → 视锥剔除 → Hi-Z 遮挡 → LOD 选档 → 诊断拷贝 → 场景 indirect 命令组装 → 阴影命令组装 → 光源分簇 → 透明层收集/排序/组装；
- **③ shadow depth**：5 层阴影深度数组按脏级联切换布局并画阴影深度图；
- **④ G-buffer**：不透明几何体写入 4 张 G-buffer 颜色附件和深度，随后 5 张图合批切到只读布局；
- **④.5 / ④.6 / ④.65 屏幕前置光照准备**：表面缓存 GI（SCGI）→ 屏幕空间环境光遮蔽（SSAO）→ 全分辨率屏幕阴影遮罩（ScreenShadow）；
- **⑤ 延迟合成 + SSR + 透明前向**：G-buffer 延迟光照合成写入 HDR 目标 → ⑤.1 屏幕空间反射（SSR）→ ⑤.2 透明前向混合 → HDR 切到只读布局；
- **⑥ Hi-Z 归约**：透明层用过深度则把深度切回只读，再从半分辨率 `mip 0` 起逐级归约生成本帧深度金字塔；
- **⑦⑧ 后处理链 + UI**：自动曝光（Exposure）→ 泛光（Bloom）→ 色调映射（Tonemap）→ 颜色直方图采样（ColorScope）→ SMAA 抗锯齿与混合 → 可选 GI 调试视图 → SMAA 终段叠加 UI 写进 swapchain；
- **⑨ 出场与提交**：swapchain 图像切到 `PRESENT_SRC_KHR`、结束命令缓冲、重置栅栏并执行一次 `queue_submit`。

## 逐段命令执行时序表

| 序号 | 段 | 录制内容（动作 / 同步 / 状态） | 写入资源与访问方式 | 读取资源与访问方式 | 同步机制 | 阶段转换（`src → dst`） | 执行形态 | 跨队列 / 跨帧 | 备注 |
|---|---|---|---|---|---|---|---|---|---|
| 1 | ① | **7 图合批进场布局屏障**（1 次 `vkCmdPipelineBarrier`）：swapchain、本槽深度、4 张 G-buffer、HDR 全部从 `UNDEFINED` 切入附件布局 | swapchain、深度、G-buffer 四色、HDR（布局切换写） | swapchain 承接呈现引擎上轮读取；其余 6 张无并发读 | 布局屏障 + `image_available`（swapchain）+ 帧槽 fence（其余 6 张） | 颜色：`COLOR_ATTACHMENT_OUTPUT → COLOR_ATTACHMENT_WRITE`；深度：`EARLY\|LATE_FRAGMENT_TESTS → 深度附件写` | swapchain 等 acquire 放行；其余 6 张已被上轮 fence 排空 | 跨帧；swapchain 对手是呈现引擎 | 7 张彼此独立的图像合并成一次屏障调用，减少驱动开销 |
| 2 | ① | 透明缓冲预填：**2×`fill_buffer`**（`t_keys` 填 `-inf`，`t_count` 清 `0`）+ **1×内存屏障** | `t_keys`、`t_count`（`TRANSFER_WRITE`） | `t_keys`、`t_count`（`SHADER_READ \| SHADER_WRITE`） | 手动录制内存屏障 | `TRANSFER → COMPUTE_SHADER` | 填充完成后才允许 ② 透明计算开始 | — | 无透明材质时整行跳过 |
| 3 | ② | **IBL 环境光烘焙**（脏帧才录）：天空捕获、球谐投影/归约、高光预过滤 | 全局探针与预过滤贴图（`SHADER_WRITE`） | 帧 UBO、天空参数（`SHADER_READ`） | 各子 pass 内交接屏障与布局屏障 | `COMPUTE → COMPUTE / FRAGMENT` | 仅太阳/天空配置变化时执行，稳态帧跳过 | — | 结束后打 `IblCapture` 计时点 |
| 4 | ② | **光线追踪加速结构与调试图**（设备支持且开启时）：待建 BLAS + TLAS 构建 + 可选调试主射线 | TLAS 缓冲、调试图（`ACCELERATION_STRUCTURE_WRITE` / `SHADER_WRITE`） | 实例表、BLAS 地址表（`SHADER_READ`） | 加速结构构建屏障 + 调试图布局屏障 | `ACCELERATION_STRUCTURE_BUILD → COMPUTE` | TLAS 建完后供调试图、GI 与 RT 阴影读取 | — | 结束后分别打 `RayTracingTlas` / `RayTracingRays` 点 |
| 5 | ② | **视锥剔除**：状态绑定 + **1×`dispatch`** + **1×`Handoff` 屏障**（关闭时改录 `fill_buffer` 填 1 + 屏障） | 剔除标记 `marks`（b3）、清零缺口标记 `gap_marks`（b9）（`SHADER_WRITE`） | 实例表（对象/模型环） | `Handoff::ComputeReadWrite`（关剔除时为 `TRANSFER → COMPUTE`） | `COMPUTE / SHADER_WRITE → COMPUTE / SHADER_READ \| SHADER_WRITE` | 与后续可见性 compute 串行 | — | 下游只有 compute 消费，dst 不再包含冗余的 `VERTEX_SHADER` |
| 6 | ② | **Hi-Z 遮挡测试**：状态绑定 + **1×`dispatch`** + **1×`Handoff` 屏障**（跳过时改录 `fill_buffer` 填 1 + 屏障） | 遮挡标记 `occ`（b6）、回写 `marks`（b3）（`SHADER_WRITE`） | **两帧前**本槽 Hi-Z 金字塔（`SHADER_READ`） | `Handoff::ComputeRead` + 同槽 fence 跨帧保护 | `COMPUTE / SHADER_WRITE → COMPUTE / SHADER_READ` | 与剔除串行；当帧无需等 ⑥ Hi-Z | 跨帧：读同槽上一轮归约出的金字塔 | 相机大跳变或预热未完成时跳过并填全可见 |
| 7 | ② | **LOD 选档**：按需清零脏槽 b8 + 状态绑定 + **1×`dispatch`** + **1×`Handoff` 屏障**（关闭时 GPU 侧把 b8 填 0） | LOD 档位环 b8（`SHADER_WRITE`） | 对象表、模型环、b8 历史档位（迟滞） | `Handoff::ComputeRead` | `COMPUTE / SHADER_WRITE → COMPUTE / SHADER_READ` | 紧接遮挡测试之后运行 | — | 选档后若开启统计，紧接着录一次异步诊断拷贝（`copy_buffer` 拷出 b3/b6/b8 给两帧后 CPU 零阻塞读回） |
| 8 | ② | **场景 indirect 组装**：状态绑定 + **1×`dispatch`** + **1×`Handoff` 屏障** | 场景命令环 b5、缺口标记 b9（`SHADER_WRITE`） | 可见标记 b3、在场环 b4、LOD 变体表 b7、档位环 b8、对象/材质环 | `Handoff::IndirectCommandRead` | `COMPUTE / SHADER_WRITE → DRAW_INDIRECT / INDIRECT_COMMAND_READ` | 与 ④ 场景间接绘制串行 | — | 不可见或透明实例的 `instanceCount` 写 0 |
| 9 | ② | **shadow 命令组装**（有脏级联时录）：WAR 屏障 + 脏级联计数清零 + 屏障 + **1×`dispatch`** + 屏障 + 回读拷贝 | 阴影命令环、原子计数缓冲（`SHADER_WRITE`） | 实例表、阴影 UBO、LOD 表与档位环 | `TRANSFER → COMPUTE` + `Handoff::IndirectCommandRead` | `COMPUTE / SHADER_WRITE → DRAW_INDIRECT / INDIRECT_COMMAND_READ` | 与 ③ 阴影深度绘制串行 | — | 支持紧凑原子压缩模式；静态帧全部跳过 |
| 10 | ② | **光源分簇（`cluster_build`）**：状态绑定 + **1×`dispatch`** + **1×`Handoff` 屏障** | 光源分簇列表（`SHADER_WRITE`） | 灯光数据、分簇参数 UBO | `Handoff::ComputeFragmentRead` | `COMPUTE / SHADER_WRITE → COMPUTE \| FRAGMENT / SHADER_READ` | 与透明收集及 ⑤ 延迟合成串行 | — | 空场或无光源时跳过 |
| 11 | ② | **透明三连**（全帧单组命令最多）：`collect`（绑定 + 1×`dispatch` + 屏障）→ `sort`（绑定 + 105×`dispatch` + 105×屏障）→ `gather`（绑定 + 1×`dispatch` + 屏障） | 排序键、索引列表、透明命令环（`SHADER_READ \| SHADER_WRITE`） | 实例表、分簇集、排序键与索引列表 | `collect` 与 `sort` 均用 `ComputeReadWrite`（共 106 道）；`gather` 用 `IndirectCommandRead` | `COMPUTE → COMPUTE`（末步 `→ DRAW_INDIRECT`） | 105 轮 bitonic 排序因轮间数据依赖严格串行，每轮内部 8192 线程并行 | — | 容量 $2^{14}$ 时排序轮数为 $\log_2 n \cdot (\log_2 n + 1)/2 = 105$；无透明材质时整行跳过 |
| 12 | ③ | **阴影深度绘制（shadow depth）**：脏层进场屏障（c0 双缓冲用 `TOP_OF_PIPE`，持久 c1..c3 用 `FRAGMENT_SHADER`）+ 逐脏级联动态渲染与不透明/MASK 间接绘制 + 脏层出场转只读 | 5 层阴影深度数组（layer 0/1 为双缓冲 c0，layer 2..4 为持久 c1..c3，深度附件写） | 阴影命令环与计数缓冲（`INDIRECT_COMMAND_READ`）、顶点/索引池、实例表、bindless 表 | 逐层精细布局屏障；未初始化闲置层一次性转 `SHADER_READ_ONLY` | 持久脏层：`FRAGMENT_SHADER → 深度附件写`；出场：`EARLY\|LATE → FRAGMENT_SHADER` | 脏级联依次渲染；与主视图颜色写入不冲突，可与等图重叠 | 持久层 c1..c3 跨帧缓存复用 | 紧凑模式用 `cmd_draw_indexed_indirect_count`，否则用 `cmd_draw_indexed_indirect`；全静态帧零屏障零绘制 |
| 13 | ④ | **G-buffer 几何写入**：`begin_rendering`（4 色 + 深度全部 CLEAR）+ 状态绑定 + **1×`draw_indexed_indirect`** + `end_rendering` | 4 张 G-buffer 颜色附件（albedo / normal / matparam / emissive）+ 深度附件 | 场景命令环（`INDIRECT_COMMAND_READ`）、实例表、顶点/索引池、bindless 表 | 帧缓冲光栅序语义 + 序号 8 的 `IndirectCommandRead` 屏障 | `COMPUTE → DRAW_INDIRECT`（命令环交接） | 单条间接绘制画完所有不透明物体，重叠像素按绘制序有序写入；全帧首次触碰 `COLOR_ATTACHMENT_OUTPUT`，在此受 `image_available` 约束 | — | `indirect_count == 0` 时只清屏不发 draw；颜色附件数须与管线声明一致（4 张） |
| 14 | ④→④.5 | **5 图合批出场布局屏障**：4 张 G-buffer 颜色 → `SHADER_READ_ONLY`，深度 → `DEPTH_STENCIL_READ_ONLY` | 4 张 G-buffer + 深度（布局切换写） | 下游 GI / SSAO / ScreenShadow / 合成 / SSR / Hi-Z（`SHADER_READ`） | 5 张独立图像合并为 1 次 `ImageBarrier::record_batch` | `COLOR_ATTACHMENT_OUTPUT \| EARLY/LATE → FRAGMENT \| COMPUTE / SHADER_READ` | 同步点：保证 G-buffer 全部落盘后再供屏幕空间与合成阶段读取 | — | dst 包含 `COMPUTE_SHADER`，同时覆盖 GI / SSAO / SSR / Hi-Z 采样 |
| 15 | ④.5 | **表面缓存 GI（SCGI）**（关闭或冻结时跳过）：世界准备（滚动/淘汰/分块）→ 辐射估计 → 世界空时滤波 → 屏幕收集/滤波/上采样 | 世界表面缓存缓冲、SCGI 1/4 与全分辨率辐照度目标（`SHADER_WRITE`） | G-buffer、深度、TLAS、光照参数（`SHADER_READ`） | 各阶段内部 `Handoff` 与图像布局屏障 | `COMPUTE → COMPUTE / FRAGMENT` | 4 个子段串行，分别打 `GiWorldPrep`、`GiEstimate`、`GiWorldFilter`、`SurfaceCache` 计时点 | 表面缓存与历史缓冲跨帧累积 | 跳过 GI 时仍会补写 3 个子段时间戳，避免查询池出现 `NOT_READY` |
| 16 | ④.6 | **SSAO**（关闭时跳过）：半分辨率遮蔽采样 + 双边上采样 | AO 遮蔽贴图（`SHADER_WRITE`） | 深度与法线 G-buffer（`SHADER_READ`） | pass 内 `Handoff` 与图像布局屏障 | `COMPUTE → FRAGMENT_SHADER` | 两步计算串行，结束后打 `Ssao` 点 | — | 关闭时合成 pass 绑定 1×1 白色占位图 |
| 17 | ④.65 | **屏幕阴影遮罩（ScreenShadow）**（关闭或空场时跳过）：全分辨率阴影求值（CSM 或 RT）+ 可选双边去噪 | 阴影遮罩图（`SHADER_WRITE` / 颜色写） | 深度、法线、阴影深度数组或 TLAS | 图像布局屏障 | 写完转 `SHADER_READ_ONLY` 供 ⑤ 合成采样 | 结束后打 `ShadowEval` 点 | — | 关闭时合成 pass 绑定 1×1 白色占位图 |
| 18 | ⑤ | **延迟光照合成**：`begin_rendering`（CLEAR HDR）+ 状态绑定（8 套描述符集）+ **1×`draw(3 顶点)`** + `end_rendering` | HDR 颜色目标（`COLOR_ATTACHMENT_WRITE`） | 帧 UBO、G-buffer 四色+深度、光源分簇、阴影、IBL、SCGI、SSAO、阴影遮罩 | 序号 14/15/16/17 的出场屏障 + 帧缓冲语义 | 承接各只读布局 | 全屏单次三角形绘制，结束后打 `Composite` 点 | — | 无深度附件，深度为 0（reverse-Z 远平面）的像素按天空背景处理 |
| 19 | ⑤.1 | **屏幕空间反射（SSR）**（关闭时跳过）：拷贝 HDR → 半分辨率光线步进 → 历史融合 → 反射合成回 HDR | 反射历史/中间目标、HDR 目标 | HDR 副本、G-buffer、深度、上一帧反射历史 | 各子 pass 布局屏障与 `Handoff` | 结束后 HDR 保持 `COLOR_ATTACHMENT_OPTIMAL` 衔接透明层 | 结束后打 `Ssr` 点 | 反射历史图跨帧复用 | 关闭时零命令零屏障 |
| 20 | ⑤.2 | **透明前向层**（无透明材质时跳过）：**合并 1 次屏障**（HDR 内存屏障 + 深度转回附件布局）+ `begin_rendering`（LOAD HDR + 深度只测不写）+ 状态绑定 + **1×`draw_indexed_indirect`** + `end_rendering` | HDR 目标（`COLOR_ATTACHMENT_READ \| WRITE` 混合） | HDR、深度（只测不写）、透明命令环（`INDIRECT_COMMAND_READ`）、6 套描述符集 | 显式内存屏障 + 深度布局屏障合并为一次 `cmd_pipeline_barrier` | HDR：`COLOR_ATTACHMENT_WRITE → READ \| WRITE`；深度：`READ_ONLY → 深度附件` | 两次动态渲染间无隐式光栅序，靠显式内存屏障串行 | — | 深度重绑屏障的 `srcAccess` 包含深度写位，确保排在 ④ G-buffer 深度写出之后 |
| 21 | ⑤→⑥ | **1×HDR 出场布局屏障**：HDR → `SHADER_READ_ONLY` | HDR 目标（布局切换写） | ⑦⑧ 自动曝光 / Bloom / Tonemap / ColorScope（`SHADER_READ`） | `ImageBarrier::color_to_sampled` | `COLOR_ATTACHMENT_OUTPUT → FRAGMENT \| COMPUTE / SHADER_READ` | 同步点，随后打 `Lighting` 点 | — | 无论有没有透明层，都在 ⑤ 段末尾统一转只读 |
| 22 | ⑥ | **Hi-Z 深度金字塔归约**：若画过透明层先补 1 条深度转回只读屏障 + **1×金字塔进场屏障** + **`levels`×`dispatch`** + **`(levels-1)`×级间屏障** | 本槽 Hi-Z 金字塔全部 mip 层（从半分辨率 `mip 0` 起，`SHADER_WRITE`） | 全分辨率槽深度（`mip 0` 读）、上一级 mip（后续层读） | 首用 `UNDEFINED → GENERAL`，复用 `GENERAL → GENERAL`（等 `COMPUTE / SHADER_READ`）；级间用 `Handoff::ComputeRead` | `COMPUTE / SHADER_WRITE → COMPUTE / SHADER_READ` | 逐级严格串行（下一级依赖上一级结果），结束后打 `HiZ` 点 | 产出留给两帧后同槽 ② 遮挡测试读取 | 金字塔直接从半分辨率 `mip 0` 起建，不再浪费全分辨率层；1080p 下约 10 级 |
| 23 | ⑦⑧ | **自动曝光（Exposure）**（关闭时跳过）：HDR 亮度直方图统计与平滑适应 | 曝光状态缓冲（`SHADER_WRITE`） | HDR 目标、上一帧曝光值 | `Handoff` 内存屏障 | `COMPUTE → FRAGMENT_SHADER` | 供随后 Tonemap 读取 | 曝光状态跨帧平滑 | — |
| 24 | ⑦⑧ | **Bloom 泛光链**（关闭时跳过）：`prefilter` + 4 次降采样 + 4 次升采样，共 **9×全屏 pass**（每次含进场屏障 + `draw(3)` + 出场屏障） | Bloom `down[0..4]` 与 `up[0..3]` 颜色目标（`COLOR_ATTACHMENT_WRITE`） | HDR 与上一级/相邻级 Bloom 纹理（`SHADER_READ`） | `record_fullscreen_sampled` 内录进出场布局屏障 | 进场等 `FRAGMENT_SHADER \| COMPUTE_SHADER`；出场转 `FRAGMENT_SHADER` 只读 | 9 个全屏 pass 逐级串行，单 pass 内像素并行 | Bloom 目标跨帧共享，不分帧槽 | `BLOOM_LEVELS = 5` 为固定常量；进场等 `COMPUTE_SHADER` 是为了兼顾上一帧 ColorScope 的计算采样 |
| 25 | ⑦⑧ | **Tonemap（恒录）+ 可选 ColorScope**：1×进场屏障 + `draw(3)` + 1×出场屏障（+ 可选直方图计算 dispatch） | 线性 LDR 目标（`COLOR_ATTACHMENT_WRITE`） | 帧 UBO、HDR、Bloom 终图、曝光状态、调色表（`SHADER_READ`） | `record_fullscreen_sampled` 布局屏障 | `TOP_OF_PIPE → COLOR_ATTACHMENT_WRITE → SHADER_READ` | 全屏单次绘制；ColorScope 只写统计缓冲，不改画面 | LDR 按帧槽分配，上一轮已被 fence 排空 | LDR 上一轮停在 `SHADER_READ_ONLY`，必须录 `UNDEFINED → COLOR_ATTACHMENT_OPTIMAL` 进场，否则触发 VUID-09592 |
| 26 | ⑦⑧ | **SMAA 边缘检测与权重混合**（关闭时跳过）：`edge` 与 `blend` 两个全屏 pass（各含进出场屏障）+ 可选 GI 调试视图 | edges / blend 中间目标（`COLOR_ATTACHMENT_WRITE`） | LDR、edges、预计算查找表（`SHADER_READ`） | `record_fullscreen_sampled` 布局屏障 | 同 Tonemap | 两个 pass 串行 | 中间目标跨帧共享或按帧槽保护 | SMAA 关闭时这两步跳过，后续 neighborhood 自动直通 |
| 27 | ⑦⑧ | **SMAA neighborhood（恒录）+ UI 叠画**：`begin_rendering`（写 swapchain SRGB view，无深度附件）+ neighborhood `draw(3)` + 可选 UI 切 overlay 管线、重绑 `set0`、逐 clip 设 scissor/push 并 `draw_indexed` + `end_rendering` | swapchain 图像（`COLOR_ATTACHMENT_WRITE`，硬件自动 sRGB 编码） | LDR、SMAA blend 图、UI 图集与顶点/索引环 | 同一次动态渲染内的光栅序保证 UI 盖在场景之上 | — | 按绘制顺序叠加，结束后打 `PostUi` 点 | — | 由 `record_neighborhood_with` 自动配对 `begin_rendering` / `end_rendering` |
| 28 | ⑨ | **1×swapchain 出场布局屏障**：`COLOR_ATTACHMENT_OPTIMAL → PRESENT_SRC_KHR` → 打 `FrameEnd` 点 → `end_command_buffer` | swapchain 图像（布局切换写） | 呈现引擎（随后 `present` 读取） | 布局屏障 + 提交级 `render_finished` 信号量交接 | `COLOR_ATTACHMENT_OUTPUT + COLOR_ATTACHMENT_WRITE → BOTTOM_OF_PIPE` | 整帧录制收尾 | 对手是呈现引擎 | 完成后进入 CPU 侧提交步骤 |

## 提交阶段（不属于命令缓冲里的命令）

`queue_submit` 是 CPU 对图形队列发起的提交调用，不录进命令缓冲。`ash_renderer` 用固定长度栈数组 `collect_submit_waits` 实现热路径零堆分配，挂在提交上的同步参数只有两类：

1. **等待项 1（必选）**：本帧槽的 `image_available` 二值信号量，等待阶段为 `COLOR_ATTACHMENT_OUTPUT`——和 ① 段里 swapchain 进场屏障配对，保证呈现引擎交出图像后，GPU 才开始颜色写入。
2. **等待项 2（按需）**：`UploadWait` 记录的上传队列时间线信号量快照值（只有票据非 0 时才追加），等待阶段为 `ALL_COMMANDS`——既让 GPU 自动等待本帧之前发出的全部上传批次完成，又在 `CONCURRENT` 队列共享模式下保证传输队列写入对图形队列可见，全程不阻塞 CPU。
3. **完成通知（signal）**：渲染提交执行完时，同时触发两个对象——按 swapchain 图像索引分配的 `target.render_finished`（交给随后调用的 `vkQueuePresentKHR` 等待），以及本帧槽的 `frame.in_flight` 栅栏（交给两帧后的 `wait_for_slot` 等待）。

## 命令规模参考

在 1080p 分辨率、透明缓冲容量 $2^{14}$ 且开启透明层的场景下，全帧命令数量的大头依然来自透明层 105 轮 bitonic 排序（贡献 105 条 `dispatch` 与 105 道屏障）。若关闭透明层（或场景里没有透明材质，现行代码会自动跳过透明三连），整帧动作命令和屏障数量都会大幅下降，其余核心渲染链路（可见性、阴影、G-buffer、延迟合成、Hi-Z、后处理与 UI）合计只需几十条动作命令和对应屏障即可完成整帧绘制。

## 来源

- `ash_renderer/src/render/frame/record_frame.rs`：`FramePool::record_frame`、`record_frame_steps` 与 `collect_submit_waits`
- `ash_renderer/src/render/stats/gpu_timer.rs`：24 位 `TimestampPoint`（`T0..T23`）打点位置与非重叠分段口径
- [整帧录制流程](整帧录制流程.md)：整帧九段的设计依据、可选段门控与参数分组说明
- [cmb状态机与命令快照](cmb状态机与命令快照.md)：三类命令在录制期与执行期的分工
- [多帧在飞竞争](../同步与队列/多帧在飞竞争.md)：帧槽栅栏、信号量与跨队列上传等待的完整竞争模型
