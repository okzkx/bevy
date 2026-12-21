# 天空盒 IBL 流程

在 9.1 有了物理天空之后，场景里的阴影面依然靠一个固定不变的常量环境色提亮，显得发平、不随天色变化。9.2 引入了 **IBL**（Image-Based Lighting，基于图像的照明）：把物理天空拍成一张 360 度全景贴图，再从这张贴图分别算出**环境漫反射**和**环境镜面高光**，让整个场景真正吃到天空的颜色和亮度变化。

**整套 IBL 只拍一次天空立方体贴图，就同时喂饱漫反射和高光两条路径；只要天空参数、太阳和相机海拔没变，每帧烘焙阶段完全跳过，零额外 GPU 计算开销。**

如果想系统学习球谐函数和拆分求和（split-sum）高光的数学原理，可以配合阅读[IBL 与无限远环境](../../../docs/笔记/光照与材质/IBL与无限远环境.md)和[SH 与光照探针](../../../docs/笔记/光照与材质/SH与光照探针.md)。

## 一张贴图，派生出两条环境光

先把整条数据流看清楚：

```text
9.1 物理天空函数 sky_radiance(dir, include_sun = false)
        │  第 ② 段计算 pass 捕获（只在天空变脏的帧运行）
        ▼
环境 cubemap（256 × 256 × 6，RGBA16F，共 9 级 mip；mip 0 是清晰原图）
        ├── SH-L2 球谐投影（采样 1024 个方向 → 归约成 9 组 RGB 系数，已折叠余弦因子）──► SH 缓冲（144 B）
        ├── sh_check 两条数值自检 ──► stats 统计缓冲（64 B）
        └── GGX 高光预滤波（生成 mip 1..8）──► 直接写回同一张 cubemap 的 1..8 级
DFG LUT 查找表（128 × 128，程序运行期只算一次）──► 存下 BRDF 积分系数 A 和 B
        ▼  第 ⑤ 段着色读取
不透明延迟合成 / 透明前向 pass 查表叠加环境漫反射与高光
```

到了第 ⑤ 段算光照时，漫反射和高光按下面的公式合在一起：

$$
E_{\text{IBL}} = \left(\text{sh\_irradiance}(\mathbf{n}) \cdot \frac{\text{diffuseColor}}{\pi} + \text{prefiltered}(\mathbf{R},\,\text{mip}) \cdot (F_0 \cdot A + B)\right) \cdot \text{ibl\_intensity}
$$

其中 $\mathbf{R} = \text{reflect}(-\mathbf{V}, \mathbf{n})$ 是视线反射方向，高光采样层数按粗糙度 $p$ 线性映射到 8 级（$\text{mip} = p \cdot 8$）。

这套设计有三个关键特点：

- **一张 cubemap 身兼两职**：**cubemap**（立方体贴图，由前后左右上下 6 个正方形面拼成的 360 度环境图）共有 9 级 **mip**（逐级缩小的贴图金字塔，0 级最清晰，级数越高越模糊）。捕获阶段把清晰天空写进 `mip 0`，后面的球谐投影和预滤波都读 `mip 0`，而预滤波算出来的不同粗糙度模糊图则直接写回同一张图的 `mip 1..8`，靠子资源范围隔开读写，省了一张图。
- **漫反射与高光同源**：两边读的是同一份天空捕获源，颜色和明暗方向天然一致；而 **DFG LUT**（提前算好的二维 BRDF 积分查找表，用来把菲涅耳项和微表面几何遮蔽的影响拆成两个系数 $A$ 和 $B$）只和微表面物理模型有关，与天空无关，所以整个程序生命周期只生成一次。
- **是后续全局光照的共同上游**：9.3 的 GlobalProbe 方向桶会复用这张 `mip 0` 换一种漫反射编码；9.7 的表面缓存全局光照（SCGI）只替换 Volume 内部不透明物体的漫反射环境光，镜面高光部分始终由这套 IBL 提供。

## 涉及的核心 GPU 资源

| 资源 | 规格与格式 | 谁往里写 | 谁从里读 |
|---|---|---|---|
| 环境 cubemap | `256 × 256 × 6`，`RGBA16F`，9 级 mip，`CUBE_COMPATIBLE` | `sky_capture` 写 `mip 0`；`prefilter` 写 `mip 1..8` | `sh_project` 和 `prefilter` 读 `mip 0`；延迟合成与透明前向读整条 9 级链 |
| DFG LUT | `128 × 128`，`RGBA16F`，1 级 | `brdf_lut`（仅首次生成一次） | 延迟合成与透明前向 |
| SH 系数缓冲 | **storage buffer**（着色器可直接读写的显存缓冲），144 B（`9 × vec4`） | `sh_reduce` | 延迟合成与透明前向读取着色；BRP `ibl_stats` 拷贝读回 |
| 自检统计缓冲 | storage buffer，64 B（存 $l = 0$ 均值与 14 条测试法线的误差） | `sh_check` | BRP `ibl_stats` |
| 投影中间缓冲 | `partial`（27 KB）与 `radiance`（16 KB） | `sh_project` | `sh_reduce` 与 `sh_check` |
| 每帧常量缓冲（帧 UBO） | 扩充至 336 B（新增 `ibl_*` 4 个字段与 `sky_uniform` 4 个字段） | 每帧开头 `write_frame_ubo` | 所有相关 pass |
| CPU 侧烘焙状态记录 | 保存上次捕获哈希 `captured_hash`、上次捕获时间、累计次数和 `dfg_baked` 标志 | 每帧 `prepare` 阶段更新 | `prepare` 脏判定与 `ibl_stats` |

## 每一帧的执行顺序

### 1. 帧开头：判断是否需要重新烘焙

每帧进入 `draw_frame` 后，按顺序完成三步准备：

1. 等待当前帧槽的 **fence**（栅栏，确保 GPU 已经彻底画完两帧前提交给这一槽的工作），然后写入本帧 336 B 的帧 UBO（包含 `ibl_enabled`、`ibl_mode`、`ibl_intensity` 和测试用的常量天空参数 `sky_uniform`）。
2. 调用 IBL 的准备逻辑（`prepare`），传入当前天空参数、太阳方向、太阳光强、相机海拔和开关状态：
   - **程序启动第一帧**：无论 IBL 开不开，先把初始化标志打开，确保所有贴图切到合法布局、所有缓冲清零。
   - **IBL 关着时**：只要首帧初始化已经做过，立刻返回空计划，后面第 ② 段完全跳过。
   - **IBL 开着时**：把 `SkySettings` 全字段、太阳方向与颜色、以及按 100 m 分档量化的相机海拔一起算成哈希值 `sky_hash`，和上次捕获的哈希对比；为了防止拖动滑块时每帧都疯狂重烘，加了一个 **0.1 秒的节流间隔**。
   - **确认变脏且过了节流窗口**：标记本帧执行天空捕获和投影预滤波（如果 DFG LUT 还没算过，顺带标记生成 DFG LUT），同时把捕获计数加 1。
3. 把准备结果打包进本帧录制参数。即使本帧不需要烘焙，采样用的 **descriptor set**（描述符集，交给着色器的资源绑定清单）依然照常传递，因为延迟合成和透明前向管线始终声明了第 4 号绑定槽。

### 2. 第 ② 段：只在脏帧运行的烘焙计算链

这一段只有在需要初始化或天空参数变脏时才录命令，严格用 **barrier**（内存与布局屏障，通知 GPU 等前一步写完再执行下一步）把读写顺序串牢：

1. **首帧一次性初始化**：把 cubemap 和 DFG LUT 的全部子资源从 `UNDEFINED` 切到 `SHADER_READ_ONLY`；用 `cmd_fill_buffer` 把 SH 缓冲和统计缓冲清零，插一条从传输写到着色器读的内存屏障。
2. **一次性生成 DFG LUT**：把 DFG LUT 切到 `GENERAL` 可写状态，派发 `(16, 16, 1)` 个计算工作组算完 $128 \times 128$ 张表，再切回只读采样态。
3. **捕获物理天空到 `mip 0`**：把 cubemap 全子资源从 `SHADER_READ_ONLY` 切到 `GENERAL`（等待上一帧片段着色器读完，这是读后写 **WAR** 屏障），同时对 SH 与中间缓冲插一道跨帧读后写内存屏障；接着派发 `sky_capture`，一次计算把 6 个面全部画进 `mip 0`。
4. **SH-L2 球谐投影与自检**：先对 `mip 0` 单独插一道写后读（**RAW**）屏障，确保捕获写完可见；随后依次运行：
   - `sh_project`：在球面上采样 1024 个方向并累加局部和；
   - `sh_reduce`：把局部和归约成最终的 9 组 RGB 球谐系数（余弦卷积因子 $A_l$ 已经折进系数里，着色时不用再乘）；
   - `sh_check`：跑两条数学自检把误差写进 64 B 的统计缓冲。
5. **GGX 高光预滤波**：从 `mip 1` 到 `mip 8` 逐级派发 `prefilter` 计算着色器，每级通过推送常量传入对应的粗糙度 $p$ 和采样数，工作组维度按 `(size / 8, size / 8, 6)` 计算。
6. **烘焙链收尾交接**：插一条计算写到片段读的内存屏障（保护 SH 缓冲），再把整张 cubemap 从 `GENERAL` 切回 `SHADER_READ_ONLY`，交给后面的光照阶段安全采样。

### 3. 第 ⑤ 段：不透明与透明着色注入

延迟合成 pass 和透明前向 pass 都绑定了 5 套描述符集（0 号帧 UBO、1 号 G-buffer / 实例、2 号光源分簇、3 号阴影、4 号 IBL）。片段着色器里的 `ibl_environmental()` 会按开关决定走哪条路：

- **IBL 关闭时**：直接把环境光选回老版本的常量 `albedo · ambient`，与步骤 8 基线逐像素完全一致。
- **IBL 开启时**：
  - 漫反射取 `diffuseColor / π · E(n) · ibl_intensity`（`E(n)` 是球谐求值后的辐照度）；
  - 高光取 `prefiltered(R) · (F0 · A + B) · ibl_intensity`；
  - 切到调试视图 9 或 10 时，画面直接输出单独的 IBL 漫反射或 IBL 高光贡献，方便肉眼排查。

**9.2.8 补充的两处防噪处理**：在斜角边缘和精细法线贴图上，高光容易冒出刺眼的白点火花。因此在进入 IBL 计算前做了两件事：先用 `ibl_normal` 把朝向背面的法线翻回面向相机的一侧，防止双面几何的背面让 DFG 查表掉进极端的掠射角；再用 `ibl_roughness`（基于屏幕空间法线导数的 Toksvig 近似）把高频法线区域的粗糙度适当撑开，让远处和边缘高光更平滑。同时修复了 `brdf_lut.wgsl` 里的积分器权重公式（先算出 $G = 4 \cdot (\mathbf{N}\cdot\mathbf{L})(\mathbf{N}\cdot\mathbf{V}) \cdot V$ 再除 $(\mathbf{N}\cdot\mathbf{H})(\mathbf{N}\cdot\mathbf{V})$），把原本用来压爆炸值的 `clamp(..., 1.0)` 降级为纯安全护栏。

### 4. 稳态帧（天空没变化时）

大多数正常渲染帧里，天空、太阳和海拔（按 100 m 档位）都没有变动。`prepare` 直接返回空计划，第 ② 段一个 `if` 判断就跳过去——**零屏障、零计算派发**。延迟合成和透明前向继续采样最近一次烘焙好的 cubemap 和 SH 缓冲，`ibl_stats` 读回的也是最近一次完整捕获的数值。

## 关闭、异常与边界情况怎么处理

| 场景 | 实际行为 |
|---|---|
| `ibl_enabled = false` | 不触发捕获，着色器跳过 IBL 项，画面与步骤 8 常量环境光逐像素一致 |
| `sky_enabled = false` 且 `ibl_enabled = true` | 9.2.8 起天空被明确为环境光的上游：天空关掉后背景回清屏色，同时联动停止捕获、环境项回退到常量 `albedo · ambient`，不再出现“背景没天空却照着天空光”的割裂感 |
| 常量天空测试开关（`sky_uniform.w = 1`） | 可见天空与环境捕获同时变成恒定亮度 $L$（绕过 `sky_intensity`），此时理论上任意法线的漫反射辐照度严格等于 $\pi L$，专门用来做解析级数值验收 |
| 太阳圆盘排除检验 | 当把三介质和地面全设为 0 时，只剩太阳圆盘；由于捕获传 `include_sun = false`，测得 SH 系数全 0、IBL 两项近似为 0 |
| 显卡缺少必要能力 | 如果设备不支持 `STORAGE_IMAGE`、线性过滤或至少 5 套描述符集，初始化直接报错退出，不静默降级 |
| 模型存在退化零法线 | 在 G-buffer 和 BRDF 公共代码里统一用 `safe_normalize` 兜底，防止 `normalize(0)` 产生 `NaN` 经 IBL 和 Bloom 扩散成全屏黑块 |
| 参数被快速连续拖动 | 受 0.1 秒节流保护，可见天空背景立刻刷新，IBL 环境光最多滞后 0.1 秒跟上 |

## 步骤 9.2 的文件分工与现行代码演进

步骤 9.2 落成时（全段共改动 37 个文件，新增 11 个文件），IBL 相关的核心模块分工如下：

| 文件（9.2 阶段路径） | 主要职责 |
|---|---|
| `src/render/passes/ibl/mod.rs` | 定义 `IblSettings` 参数与帧内烘焙绘制参数结构 |
| `src/render/passes/ibl/environment.rs` | 管理整套 IBL 资源（贴图、视图、采样器、缓冲、6 条计算管线和描述符集）、脏判定、`record_bake` 录制与诊断读回（退出时严格按“管线 → 池 → 布局 → 采样器、视图先于贴图”的顺序销毁） |
| `shaders/common/ibl.wgsl` | 立方体贴图面坐标与方向互转、球谐基函数与 `sh_irradiance`、GGX 重要性采样、拆分求和 `ibl_specular`，以及 9.2.8 补上的 `ibl_normal` / `ibl_roughness` |
| `shaders/scene/ibl/*.wgsl`（共 6 个着色器） | 分别实现天空捕获（`sky_capture`）、球谐投影（`sh_project`）、归约（`sh_reduce`）、自检（`sh_check`）、高光预滤波（`prefilter`）和 DFG 生成（`brdf_lut`） |
| `src/remote/features/ibl.rs` | 提供 `ibl_set`、`ibl_stats`、`ibl_census`（含 9.2.8 新增的 DFG 单行回读 `row`）三个远程调试接口 |

同时对既有管线做了几处配合扩展：

- `frame_uniform_table.rs` / `frame.wgsl`：帧 UBO 扩到 336 B，加入 `ibl_*` 与 `sky_uniform` 字段。
- `barrier.rs`：`ImageBarrier` 支持按 `base_mip` / `level_count` / `base_layer` / `layer_count` 精准切换局部子资源布局，满足同图不同 mip 级交接的需求。
- `gbuffer_composite.wgsl` / `transparent_forward.wgsl` 及对应管线：新增第 4 号绑定槽 `IBL_SET_DESC`，接入 `ibl_environmental` 和调试档 9 / 10。
- `record.rs` / `perf.rs` / `stopwatch.rs`：在第 ② 段开头插入 IBL 烘焙录制，并新增 `gpu_ibl_capture_ms` 耗时统计。
- `sky.wgsl`：支持 `sky_uniform` 常量分支，并在 9.2.8 补上 1 m 最低海拔兜底和稳定球求交公式 `d = c² - k` 消除地平线以下椒盐噪点。

> 现行代码提示：在后续步骤 13.2 / 13.5 的模块化重构中，原本塞在 `environment.rs` 里的大文件已经被拆成 `ash_renderer/src/render/passes/ibl/` 下的标准四层目录（`config/`、`resources/`、`passes/`、`port/` 以及总控入口 `ibl_gpu.rs` 的 `IblStage` / `IblGpu`）。想对照最新代码目录和两阶段初始化方式，请直接查阅[代码阅读路线](../../../docs/阅读路线/路线.md)。
