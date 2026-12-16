# Shadow v2：稳定级联方向光阴影、硬件 PCSS 与接触阴影

把传统的四级联方向光阴影（CSM，Cascaded Shadow Maps，按离相机的远近把视野切成四段、分别渲染不同精度的阴影深度图）放进一个 345 m 的大城市街区场景里，往往会同时碰上两个头疼的毛病：**镜头稍微一转，满地阴影边缘像锯齿一样来回爬行；同时阴影渲染耗时居高不下，还把 GPU 的双帧并行拖成串行卡顿**。

**Shadow v2 的核心思路是用五根互相配合的支柱一起解决“稳定、省时、软硬自然”三个目标：用与相机位姿解耦的解析外接球加硬件 `depthClamp` 锁死阴影稳定性与深度精度；用 5 层 `D16_UNORM` 深度数组加两级缓存调度消灭跨帧阻塞和重复光栅化；再用独立全屏 `ScreenShadow` 配合硬件比较滤波 PCSS 和短步进接触阴影，在毫秒级预算内做出物理尺度的软阴影和厘米级接地感。**

## 为什么传统 CSM 在大场景里又慢又抖

常规教科书写法一旦进了几百米的大街区，通常会连续踩中五个结构性陷阱：

1. **动态远裁破坏了纹素对齐（Texel Snapping）**：很多实现喜欢拿“当前视野内最远物体的深度”当阴影覆盖远距 `far`。镜头一转，视野里最远物体忽近忽远，每个级联的覆盖半径跟着实时伸缩，单个阴影纹素（texel，阴影图上的一个像素）对应的世界尺寸逐帧变化，任何对齐公式都会彻底失效，结果就是整屏阴影边缘不停爬行抖动（Shimmering）。
2. **单张近级联深度图引发跨帧停顿**：引擎采用双帧在飞（`MAX_FRAMES_IN_FLIGHT = 2`，CPU 可以提前录下一帧，让两帧在 GPU 上错峰重叠执行）。如果每帧都往同一张 `c0` 深度图里覆写，下一帧开头的深度写入（`EARLY_FRAGMENT_TESTS`）就必须死等上一帧片元着色器（`FRAGMENT_SHADER`）采样完它才能动手（写后读 / 读后写等待，即 WAR 屏障阻塞），双帧并行直接退化成一帧等一帧。
3. **软件手写全屏 PCSS 既慢又浪费**：在延迟合成着色器里直接用 `textureLoad` 手写 32～64 次采样的软件循环，一方面浪费了 GPU 纹理单元自带的 2×2 硬件深度比较滤波（PCF，Percentage-Closer Filtering），另一方面还会让原本不需要阴影的天空背景和背光面像素一起跟着跑分支。
4. **没开硬件深度钳位（`depthClamp`）被迫拉出 350 m 长深度盒**：为了防止头顶的高楼屋顶或树冠因为离太阳太近而被裁掉（导致丢影），传统做法不得不把正交光盒的近平面一直拉到整个场景最高点。这会让 `c0` 的深度范围被硬生生拉长到几百米，深度精度瞬间被稀释 5 倍以上；到了低仰角日落时，调小偏置会出现自遮挡条纹（Acne，阴影粉刺），调大偏置影子又会脱离脚底飘起来（Peter-Panning），左右为难。
5. **只裁切一级 MASK 与硬切级联交界**：如果只有最近的 `c0` 做树叶 alpha 裁切，树影在 9 m 交界处就会突然从精致的镂空变成一整块实心黑斑（问题 F29）；如果级联之间没有平滑过渡、最远边界没有柔和淡出，地面上就会出现一条跟着相机跑的明暗硬切线和远处阴影突然消失的悬崖（问题 F30）。

## Shadow v2 整帧流转总览

在深入五根支柱之前，先看一眼 Shadow v2 在一帧渲染里的完整数据流：

```mermaid
flowchart LR
    A["CPU 缓存调度<br/>ShadowCacheState<br/>(计算 dirty_mask)"] --> B["② shadow_build<br/>独立单趟剔除与命令组装<br/>(仅处理脏级联)"]
    B --> C["③ shadow_depth<br/>不透明无 FS + MASK 管线<br/>写入 5 层 D16_UNORM 数组"]
    C --> D["④.65 ScreenShadow<br/>硬件 PCSS v2 + 接触阴影<br/>(或可选 RT 真值后端)"]
    D --> E["全分辨率 ShadowMask<br/>(R8_UNORM)"]
    E --> F["⑤ gbuffer_composite<br/>set7 单次 textureLoad 直读"]
    C --> G["⑥ transparent_forward<br/>set5 轻量 4-tap 硬件 PCF"]
```

当 `ShadowSettings::enabled = false` 时，②③④.65 三个阶段全部跳过，合成端改为绑定一张 `1×1` 纯白占位图（值为 `1.0`），不透明和半透明着色器都能零分支地得到恒等无阴影结果。

## 支柱一：稳定解析级联与硬件 `depthClamp` 紧深度盒

为了彻底锁死阴影边缘不爬行、同时保住日落低仰角下的深度精度，级联矩阵拟合（`ash_renderer/src/render/passes/shadow/config/cascades.rs`）做了三件事：

- **有效阴影远距与相机完全解耦**：`effective_shadow_distance` 只由当前画质档位的配置远距和场景静态世界包围盒决定（小场景保底 `60 m`），绝不随相机旋转或视野变化而伸缩。四级切分采用对数与均匀混合的 PSSM 公式（混合系数 `SHADOW_SPLIT_LAMBDA = 0.76`）。
- **解析最小外接球 + 半径量化 + 原点纹素对齐**：对每一段视锥切片 `[d0, d1]` 直接解析求出最小外接球半径，并把半径向上量化到 `1/16 m` 的整数倍，再以世界原点为锚点把光空间中心对齐到整数纹素网格。无论相机怎么旋转和平移，每一级的 `texel_world`（每纹素对应米数）和 `splits`（切分距离）都严格恒定，实测连续移动旋转 120 帧漂移为 `0.000000`。
- **硬件 `depthClamp` 紧深度盒**：光空间正交投影的深度范围 `[z_bottom, z_top]` 只紧贴当前接收球加上局部投射体裕量（四级分别为 `20 / 35 / 55 / 80 m`），不再为了迁就远处高楼而无限拉长——在 15° 低仰角日落下，`c0` 的深度精度提升了 **5.7 倍**。与此同时，只有专门用于视锥剔除的近太阳裁剪面 `cull_planes[5]` 会推到整个场景顶部，确保高处屋顶和树冠照常进入光栅化，并由硬件 `depthClamp` 自动钳位到 `z = 1.0`（reverse-Z 反向深度下的最近平面），既保住高处建筑的投影，又不稀释接收面的深度精度。

## 支柱二：5 层 `D16_UNORM` 深度数组与两级缓存调度

深度图不再是 4 张沉重的 `D32_SFLOAT` 单独贴图，而是合并成一张 **5 层 `texture_depth_2d_array`**，格式采用 16 位无符号归一化深度 `D16_UNORM`（因为有了紧深度盒 + 硬件深度偏置，16 位精度完全够用）。以 Medium 档为例，`1536² × 5` 只占 **`22.5 MiB`**，比旧版 4 张 `D32` 整整省下 **`29.5 MiB`** 显存。

五层的分工非常清晰：

- **`layer 0` 与 `layer 1`：双缓冲 `c0`（乒乓轮换）**。这里守着一条关键不变式：**只有当本帧 `c0` 确实脏了（`(dirty_mask & 1) != 0`）时，才翻转 `active_c0_layer ^= 1`**。这样静态跳过帧永远读到最近一次画好的有效 `c0`，而需要重绘 `c0` 的脏帧永远写向“上一在飞帧没在读的那一层”，因此深度图布局转换可以安全使用 `src_stage = TOP_OF_PIPE`，彻底消灭双帧并行时的跨帧阻塞。
- **`layer 2 / 3 / 4`：持久缓存 `c1..c3`**。这三个远级联不用每帧重画，只有被判为脏的层才录制 `FRAGMENT_SHADER` 屏障并重新写入，干净层零屏障、零写入。

决定每帧哪些级联要重画的，是位于 `ash_renderer/src/render/passes/shadow/passes/scheduler.rs` 的两级缓存状态机 `ShadowCacheState`：

- **全静态帧直接跳过**：如果相机、太阳方向、场景动态脏状态和阴影配置都没变，且未触发强制刷新，本帧 `dirty_mask = 0`，直接跳过 ② 剔除组装和 ③ 深度光栅化，`gpu_shadow_ms` 降到约 **`0.002 ms`**。
- **动态相机错帧轮转**：相机移动时，`c0` 每帧刷新；`c1..c3` 在拟合时预先外扩了 `1.10×～1.20×` 的安全裕量（给平移留出缓冲带）。只要相机还在缓存的安全平移半径内，远级联就不必立刻重绘，每帧最多只挑 1 个超过错帧周期的远级联轮转刷新，把峰值均匀摊薄——实测 Emerald 场景连续移动 120 帧，`c2` 与 `c3` 的跳过率达到 **`82%～83%`**。
- **动态光照与几何零滞后**：一旦太阳转动、场景有物体移动或增删、投影参数或配置变更，或者外部要求 `force_update = true`，当帧立即失效并全量刷新全部 4 个级联，不留残影。

## 支柱三：独立单趟剔除、无片元管线与多级联 MASK

为了把深度光栅化的开销压到最低，剔除与绘制阶段也做了彻底重构：

- **脱离主相机的独立单趟剔除（`shadow_build.wgsl`）**：不再复用主相机的 `cull.wgsl`，而是针对 `dirty_mask` 置位的脏级联，在一个计算着色器里一趟完成世界包围盒推导、六平面视锥剔除、远级联亚 texel 小物体剔除、光空间独立 LOD（细节层级）选择，以及原子压缩写入间接命令缓冲。其中亚 texel 剔除会按 `c1..c3` 分别乘 `1× / 2.5× / 5×` 系数过滤掉在远级联阴影图里连一两个纹素都占不到的细碎小物（Ultra 档把阈值置 `0` 关闭该剔除，保留全部细节）。
- **真正不带片元着色器的不透明管线**：移除原本的空 `fs_main`，管线入口只保留 `vs_main`（见 `passes/shadow/passes/depth_pass.rs`），释放光栅器最大双倍深度写入速率。双面材质通过 `MaterialRecord` 偏移 60 字节的 `MATERIAL_FLAG_DOUBLE_SIDED` 标志位区分；普通单面物体默认开启背面剔除（`CullModeFlags::BACK`）和硬件 reverse-Z 深度偏置 `[-1.25, -1.75, clamp = -0.01]`，把消除自遮挡粉刺的重任交给硬件斜率偏置，大幅减轻片元端人为法线抬升带来的漂浮感。
- **多级联带 mip 采样的 MASK 阴影**：`MASK` 管线不再写死只切 `c0`，而是按画质档位覆盖 `c0..c2`（Low 仅 `c0`，Medium / High 为 `c0 + c1`，Ultra 为 `c0..c2`）。在 `shadow_write_mask.wgsl` 的一致控制流里使用 `textureSampleBias(..., -0.5)` 做带轻微负偏置的自动导数 mip 采样，既根治了树影在近中景交界突然变成黑块的割裂感（F29），又消除了锁定 mip 0 引起的高频闪烁。

## 支柱四：独立全屏 `ScreenShadow`、硬件 PCSS v2 与接触阴影

把阴影求值从延迟合成着色器 `gbuffer_composite.wgsl` 里抽出来，放到 ④.65 阶段做成一张独立的全分辨率全屏计算 pass（`ash_renderer/shaders/scene/shadow/screen_shadow.wgsl`），输出单通道 `R8_UNORM` 的 `ShadowMask`（1600×900 仅占 **`1.37 MiB`**）：

- **提前早退省算力**：天空背景（`depth <= 0`）直接输出 `1.0`，背对太阳的表面（`NoL <= 0`）直接输出 `0.0`，完全跳过阴影采样。
- **延迟合成零负担读取**：`gbuffer_composite.wgsl` 只在 `set7` 做一次按像素坐标的 `textureLoad` 取出阴影可见度，把着色器寄存器压力降了下来。
- **物理尺度的硬件 PCSS v2（`shaders/common/shadow.wgsl`）**：
  - 绑定硬件比较采样器 `sampler_comparison`（`CompareOp::GREATER_OR_EQUAL` + `LINEAR`），每次调用 `textureSampleCompareLevel` 由纹理单元硬件完成 2×2 双线性深度比较滤波。
  - **世界尺度半影公式**：PCSS（Percentage-Closer Soft Shadows，百分比渐近软阴影）先在遮挡体搜索盘里估算平均遮挡体距离 `blocker_dist_m`，再结合太阳物理角半径的正切值 `tan(sun_angular_radius)` 算出世界空间半影宽度 `penumbra_m = blocker_dist_m * tan_sun * 2.0`，换算成当前级联的采样半径——离物体越近影子越锐利，离遮挡物越远半影越柔和，彻底消除“近级联硬、远级联糊”的尺度倒挂。
  - **双端早退与 RPDB**：如果搜索盘里完全没撞到遮挡体，直接返回 `1.0`；如果全盘都被遮挡且算出的半影半径落在搜索盘内部，直接返回 `0.0`，两种情况都省掉后面的全部 PCF 循环。同时在一致控制流内先算世界坐标的屏幕导数 `dpdx/dpdy`，推导接收面在光空间的深度梯度 **RPDB**（Receiver Plane Depth Bias），精准贴合斜坡表面，配合仅 `0.35~1.0` texel 的轻微法线抬升，告别阴影粉刺和漂浮。
  - 配合高频蓝噪声风格的 **IGN**（Interleaved Gradient Noise，交错梯度噪声）做采样盘旋转，静态画面零沸腾。在 Medium 档下，全屏 `ScreenShadow` 仅耗时约 **`0.35 ms`**。
- **级联过渡与远距淡出（解决 F30）**：在每级联末尾 12% 深度处建立过渡带。Low / Medium 档采用 IGN 抖动单采样在相邻两级间概率切换（过渡带采样数不翻倍，同时抹平硬切线）；High / Ultra 档对相邻两级做双级平滑混合。最远一级末尾 12% 距离再做 `smoothstep` 淡出到 `1.0`，消灭阴影在远距突然截断的悬崖感。
- **屏幕空间接触阴影（Contact Shadows）**：级联阴影图就算精度再高，面对几厘米高的路沿、栏杆底座和墙脚仍可能因为法线抬升留出一条亮缝。`screen_shadow.wgsl` 对中近距（`view_depth <= 28 m`）且尚未完全处于阴影中的受光像素，沿太阳方向在 G-buffer 深度图上做短距离光线步进（Medium 档 10 步、基础步长 `0.25 m`，附带厚度窗口检验和屏幕边缘衰减防黑边），只增加 **`+0.09 ms`**，就能补出极扎实的厘米级接地感。
- **半透明物体接影**：半透明前向着色器（`transparent_forward.wgsl`）无法读不透明专用的 `ShadowMask`，而是通过 `set5` 直接对 5 层深度数组做轻量 4-tap 硬件比较采样（`shadow_visibility_fast`），并遵循相同的总开关和远距淡出规则。

## 支柱五：四档画质预设、调试视图与可选光追真值后端

所有画质参数统一集中在 `ash_renderer/src/render/passes/shadow/config/quality.rs` 的 `ShadowQualityPreset` 里管理，同时参数合法范围统一由 `SHADOW_PARAM_RANGES` 驱动，egui 调试面板和 BRP 远程接口共享同一份定义，避免跨层数值漂移：

| 参数 | Low | Medium（默认推荐） | High | Ultra |
|---|---|---|---|---|
| 阴影图分辨率 | `1024²` | `1536²` | `2048²` | `2048²` |
| 覆盖远距 | `80 m` | `120 m` | `180 m` | `260 m` |
| MASK 裁切级联数 | `1`（`c0`） | `2`（`c0+c1`） | `2`（`c0+c1`） | `3`（`c0..c2`） |
| 硬件 PCSS（遮挡搜索 + PCF 采样） | 关（4-tap PCF） | 开（8 + 8） | 开（12 + 12） | 开（16 + 16） |
| 动态远级联错帧周期 `[c0..c3]` | `[1, 2, 4, 8]` | `[1, 2, 4, 6]` | `[1, 1, 3, 5]` | `[1, 1, 2, 4]` |
| 远级联安全外扩倍率 `[c1..c3]` | `1.12 / 1.14 / 1.15` | `1.12 / 1.12 / 1.14` | `1.10 / 1.12 / 1.14` | `1.10 / 1.15 / 1.20` |
| 亚 texel 小投射体剔除基线 | `2.0` | `1.25` | `0.75` | `0.0`（关闭） |
| 接触阴影（步数 / 基础长度） | 关 | 开（10 步 / `0.25 m`） | 开（12 步 / `0.30 m`） | 开（16 步 / `0.35 m`） |
| 级联过渡方式 | IGN 抖动单采样 | IGN 抖动单采样 | 双级平滑混合 | 双级平滑混合 |
| 阴影空间去噪 pass | 关 | 关 | 开 | 开 |

为了方便肉眼诊断，系统还内置了两套强力验证工具：

- **三种调试视图**：`Cascades`（绿/青/橙/红着色显示四级联分区与远距灰化淡出）、`Mask`（直出全屏 `ShadowMask` 灰度）和 `MapSlice`（直接检查单层阴影深度图）。只要任意调试视图处于开启状态，渲染循环会自动锁定中性曝光 `1.0` 并跳过屏幕空间反射（SSR），避免后期调色和反射干扰诊断画面。
- **可选硬件光追太阳阴影真值后端（`screen_shadow_rt.wgsl`）**：复用场景已有的硬件光线追踪顶层加速结构（TLAS）和带 alpha 裁切的求交函数 `trace_occluded_masked`，沿太阳方向圆盘采样直接写出同一张 `R8_UNORM` `ShadowMask`（同时跳过 CSM ②③ 阶段）。下游合成着色器零改动，既可以作为高端无偏移软硬阴影选项，也能随时与 CSM v2 同屏切换对比，检验级联偏置和半影宽度的物理准确性。

## 来源与源码结构对照

Shadow v2 的 Rust 代码严格按四层架构组织在 `ash_renderer/src/render/passes/shadow/` 下，着色器位于 `ash_renderer/shaders/scene/shadow/` 与 `ash_renderer/shaders/common/`：

- **配置层（`config/`）**：`cascades.rs`（PSSM 切片、稳定包围球与 `depthClamp` 紧深度盒）、`quality.rs`（四档预设 `ShadowQualityPreset`）、`settings.rs`（`ShadowSettings`、`ShadowBackend`、`ShadowDebugMode` 与 `SHADOW_PARAM_RANGES`）
- **资源层（`resources/`）**：`depth_array.rs`（5 层 `D16_UNORM` 深度数组与双缓冲 `c0` 视图）、`mask_targets.rs`（全分辨率 `R8_UNORM` `ShadowMask` 与 `1×1` 白图）、`buffers.rs`（不透明与紧凑 MASK 间接命令缓冲）、`targets.rs`、`uniforms.rs`
- **执行层（`passes/`）**：`scheduler.rs`（`ShadowCacheState` 两级缓存与错帧调度）、`cull_build.rs`（独立剔除组装）、`depth_pass.rs`（不透明无 FS 与 MASK 深度管线）、`screen_shadow.rs`（全屏 `ScreenShadow`、去噪与 RT 后端调度）
- **控制面与入口（`port/` 与顶层）**：`port/commands.rs`、`port/stats.rs`、`shadow_gpu.rs`、`mod.rs`
- **着色器**：
  - 公共算法与 UBO：`ash_renderer/shaders/common/shadow.wgsl`、`ash_renderer/shaders/common/shadow_ubo.wgsl`
  - 阴影专用 pass：`ash_renderer/shaders/scene/shadow/shadow_build.wgsl`、`shadow_write.wgsl`、`shadow_write_mask.wgsl`、`screen_shadow.wgsl`、`screen_shadow_rt.wgsl`、`shadow_denoise.wgsl`
  - 下游消费方：`ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`（`set7` 读 `ShadowMask`）、`ash_renderer/shaders/scene/transparent/transparent_forward.wgsl`（`set5` 4-tap 硬件比较采样）
- 相关阅读：[Alpha 裁切与 MASK 材质](Alpha裁切与MASK材质.md)（MASK 阴影拆分与资产裁切口径）
