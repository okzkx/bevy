# SCGI 与 Unity 6000.7.0f1 URP 源码逐行对照审计与可落地优化方案

> **审计时间**：2026-12-27 ｜ **审计模型**：6 路并行只读 `Gemini Carbon (High)` 逐行精读 + 主 Agent 源码交叉核验  
> **基准对照真源**：Unity `6000.7.0f1` 内置 `com.unity.render-pipelines.core`（`Runtime/Lighting/SurfaceCache`、`Runtime/Sampling`、`Runtime/PathTracing/MaterialPool`、`Runtime/UnifiedRayTracing`）+ `com.unity.render-pipelines.universal`（`SurfaceCacheGIRendererFeature`、`SurfaceCacheGIVolumeOverride`、`GlobalIllumination.hlsl`、`Lighting.hlsl`、`AmbientOcclusion.hlsl`、`BRDF.hlsl`、`ExposureFunctions.hlsl`）  
> **被审代码范围**：`ash_renderer` 当前 `main` 全量 SCGI 源码（Rust 宿主 + 全部 GI/IBL/RT/SSAO/Composite/Exposure WGSL 着色器 + `ash_remote` 接口与历史 `9.10`/`12.3` 遗留项对账）

---

## 一、核心结论：为什么当前 `ash_renderer` 的 SCGI 细节效果明显落后于 Unity？

经对双端全部源码逐行、逐公式、逐常数对照，当前 `ash_renderer` 的 SCGI 在“宏观能出间接光、显存可控、不崩溃”的工程基座上已相当扎实，但**细节观感（砖缝/浮雕凹凸、墙角接地接触阴影、薄墙防漏光、深室内纵深反弹亮度、曲面光滑度、局部光/自发光近场泛光、移动响应）明显落后于 Unity URP**，根本原因并非单一参数没调好，而是由 **7 组可数学证明的底层实现缺陷叠加**所致：

1. **微细节与接触阴影被硬性洗白（头号观感落差）**：
   - `gbuffer_composite.wgsl:166` 将 SCGI 漫反射上的 `min(occlusion, ao)` 强行稀释至 **35%**（`mix(1.0, min(occlusion, ao), 0.35)`），叠加 `ssao.wgsl:151` 的 `0.2` 硬底与 `ndv < 0.30` 掠射淡出，哪怕 glTF 烘焙 AO 或 SSAO 为 `0.0`（纯黑深缝）也被强抬到 `0.65~0.72`；而 Unity URP 对 SCGI 全额施加 **100%** `min(ssao, material_ao)` 并支持 `Direct AO`。结果体素（0.25–0.5m）解析不了的砖缝、雕花、家具接地缝一开 SCGI 就全部泛白“发飘”。
2. **L1 SH 双重余弦预乘（`a=b=0.6`），导致深室发黑 + 法线贴图扁平 3.1×~8.3×**：
   - `sampling.wgsl:13-14, 130-142` 把平坦几何法线的 $\cos\theta_p$ 预乘进 $L_0$ 与 $\mathbf{L}_1$，导致求值核退化为 $0.6(\omega\cdot n_p)[1 + (\omega\cdot n)]$（而非真实 $\cos\theta$ 或 Unity Ramamoorthi 核 $0.25 + 0.50(\omega\cdot n)$）：
     - 掠射反弹光每跳丢失 **37%～40%** 能量（2 跳剩 `36%`，3 跳剩 `21.6%`），深室内与墙角迅速死暗；正射顶光反倒虚增 **+20%**；
     - 掠射间接光扫过砖墙/浮雕法线贴图时，凹凸对比度比 Unity 弱 **3.1 倍～8.3 倍**；
     - $\|L_1\|/L_0$ 上限腰斩为 `1.0`，`compression.wgsl:9` 却仍按 `[-2, 2]` 编码，白白浪费 `RGBA8` 一半量化精度。
3. **几何平法线崩溃 + 线性指数双边权重 + 三重过度模糊，把边缘和角落抹成一片雾**：
   - `cell.wgsl:178-226` 5-tap `flat_normal` 在视口内部禁用单边差分且用死门限 `1.5%`，导致所有轮廓边缘与掠射墙面全部崩回**法线贴图 `normal_raw`**，击穿 16 方向桶与双边权重（Unity 用 9-tap 二阶 NDC 外推 `2*near - far`，永不回退法线贴图）。
   - `compression.wgsl:38-45` 平面距离权重用一次指数 `exp(-|d|/s)` 替代 Unity 高斯平方 `exp(-0.6931472*(d/s)^2)`，平行深度断层漏光高出 **25.5 倍～22.6 万倍**，且 `< 1m` 近景锁死 `1cm` 地板糊穿线脚。
   - 世界空间 `spatial_filter`（中心权重仅 7.7%～17.2%，且回灌 `estimation` 多跳）+ 额外 1/4 屏 `screen_temporal`（`alpha=0.10` 90% 递归双线性糊化）+ 2 幂大跨步 `DENOISE_STEPS=[1,2,4,8]`（Medium 3 遍滤波面积是 Unity Medium `{1,2}` 的 **5.3 倍**，Ultra 4 遍达 **14 倍**）形成三重涂抹。
4. **多项确定性硬伤 Bug 直接制造黑块、漏光、局部光归零与采样塌缩**：
   - `patch_alloc.wgsl:245-272` 满 8 帧后永久锁死 `patch_geometry`，薄墙背面或暗缝先建的锚点被提权保活却永不移回可见正面（永久死黑块/穿墙漏光 + 失去亚体素空间积分）；
   - `patch_alloc.wgsl:233-235` 的 `(frame & 1)` 与 `lookup.wgsl:99` 的 `(frame * 7) % 16` 模 2 奇偶锁死，导致 31.9% 级联体积内全部奇像素列（含 `screen_guide` 唯一参考点 `(1,1)`）永久不播细级联；
   - `estimation.wgsl:290-302` 局部点/聚光重连接射线从 `position` 算距离却从抬升最高 `6cm` 的 `origin` 打 `tmax = dist - 0.02` 阴影射线，导致 **Cascade 1+ 及 `>13.3m` 处局部光 GI 反弹 100% 自遮挡归零**；
   - `lod_groups.rs:150-161` BLAS 强制选最粗 LOD（LOD 3），而默认 `floor_anchor = false` 下 `row_scan.rs:342-377` 往 `objects[slot]` 写 LOD 0，导致带 LOD 组的实体光追三角形索引跨网格错读；
   - `estimation.wgsl:491-503` 轮转跳帧未除 `effective_stride` 即用 `gi.frame.x` 算 R2 下标，因 $4\alpha_0 \equiv 0.0195 \pmod 1$ 发生数论共振塌缩，Low 档冻结前 **78.5% 半球仰角从未采到**；
   - `estimation.wgsl:56, 258, 385` 把 `EMISSIVE_MIN_DIST_SQ = 0.25`（0.5m）塞进 MIS `pdf_nee`，导致灯带/灯牌 0.5 米内损失 **95.8%** 能量；
   - `estimation.wgsl:178-186` 忽略 `hit.front_face` 与 `DOUBLE_SIDED`，迫使 `ray_offset` 抬升至 `1.25cm~6.0cm`（Unity 0.5mm 的 **25~120 倍**）穿透薄隔墙。
5. **屏幕查表与上采样多处退化，暴露体素方块、16 桶折面与室内蓝天漏块**：
   - `screen_gather.wgsl:205-288` 中心未命中直接早退写 `cov=0`（合成端将 100% 未门控室外晴空 `ibl.diffuse` 与晴空高光捅进暗室），`lookup_samples = 2/4/8/16` 全程执行相同代码，缺少法线锥抖动（曲面暴露 16 桶硬折面）与 `rank == 0` 可见性校验；
   - `upsample.wgsl:68` 相对 `(1,1)` 子像素恒偏 `0.5px`，沿用 `nd^8` 截断曲面插值并用单点赢家通吃兜底，在圆柱/圆弧产生 4×4 马赛克台阶。
6. **高档位体素分辨率未随档升级 + 强制跳帧轮转 + 静态/动态门控误冻结**：
   - High/Ultra 档 `res` 锁死 `32`（`0.5m`，体积比 Unity Ultra `64`/`0.25m` 粗 **8 倍**）；Medium 档 `rotation_stride=3` 即便预算仅用 20% 仍强行跳过 66.7% 槽；
   - `patch_gate_on` 在物体移动时冻结 1m 外所有已收敛面片同时全屏 16 帧强噪重置；`enclosed_indoor` 仅测相机头顶 64 射线导致“拱廊/室内看窗外阳光”永久误冻结；`local_change` 被 `patch_global_drive` 乘零锁死引发 9.55s 滞后与流送残影永久冻死；`Defrag` 单帧仅扫 `1,024` 槽（比 Unity 慢 256 倍）且零空洞区仍洗牌搬移 96.9% 活槽。
7. **后处理（AutoWB + 自动曝光）在屏幕末端二次破坏室内 SCGI 观感**：
   - `AutoWbState::update`（`auto_wb.rs:146-158`）默认强开 `ColorScope` 且白天室内不乘 `outdoor_factor`，把 SCGI 暖色反弹（Color Bleeding）当色偏施加最高 ±30% 反向冷色增益洗成泥灰（还在 ACES 后的 sRGB 伽马域乘增益）；
   - `ExposureTargets` 双帧槽独立 `states[0/1]` 喂单帧 `dt` 导致暗适应半速（8.6s）与 30Hz 奇偶闪烁，室内默认 `key×gain=0.08` 偏暗 **-1.17 EV**，切场景不复位 `ExposureSettings.key`。

---

## 二、审计覆盖账本与全链路对比架构

### 2.1 六路 `Gemini Carbon (High)` 覆盖清单（100% 逐行精读，零未读行）

| 批次 | 职责域 | Unity 6000.7.0f1 已读文件 | `ash_renderer` 已读文件 | 核心检出 |
|---|---|---|---|---|
| **B1** | 数学底座、级联、FlatNormal、L1 压缩、分配/滚动/淘汰/整理 | 14 个（1,767 行） | 14 个（2,633 行） | 3 P0 / 5 P1 / 3 P2 / 1 P3 |
| **B2** | 辐射估计、路径追踪、多跳、点聚光、自发光、材质、QMC | 13 个 + 13 佐证文件 | 14 个 + 26 佐证文件 | 4 P0 / 6 P1 / 3 P2 / 1 P3 |
| **B3** | Patch 空间/时域滤波、GlobalProbe、天空/IBL 能量衔接 | 7 个 + 11 佐证文件 | 10 个 + 19 佐证文件 | 0 P0 / 4 P1 / 3 P2 / 1 P3 |
| **B4** | 屏幕引导/查表/时域/去噪/上采样、G-Buffer/SSR/透明合成 | 10 个 + 14 佐证文件 | 16 个 + 16 佐证文件 | 4 P0 / 5 P1 / 2 P2 / 1 P3 |
| **B5** | CPU 宿主调度、Pass 时序、四档预设、屏障、动态失效 | 5 个大 C#（5,526 行） | 12 个（4,047 行） | 2 P0 / 6 P1 / 4 P2 / 1 P3 |
| **B6** | SSAO/曝光/AutoWB 耦合、诊断/探针/BRP/契约测试、历史对账 | 11 参照文件 | 45+ 文件 + 4 历史报告 | 1 P0 / 5 P1 / 4 P2 / 1 P3 |

### 2.2 每帧 Pass 流水线与缓冲流向差异图

```mermaid
flowchart LR
    subgraph U["Unity 6000.7.0f1 URP"]
        direction TB
        U1["FlatNormalResolution<br/>9-tap 2*near-far 全屏图"] --> U2["Scrolling(1v) → Eviction → Defrag(全池wave)"]
        U2 --> U3["Screen PatchAlloc<br/>RandomPermute + MV重投影 + 每帧刷新geo"]
        U3 --> U4["GlobalProbe(按需) → PunctualLight(16/灯) → Estimation(stride=1)"]
        U4 --> U5["Irradiances[0] 严格隔离供多跳<br/>SpatialFilter → Irradiances[1]<br/>TemporalFilter(0.90~0.95) → Irradiances[2]"]
        U5 --> U6["BounceAlloc(仅rank1, 1024)"]
        U6 --> U7["ScreenLookup(切平面+锥抖动+rank==0)<br/>→ Denoise(2~3遍 {1,2,2,3}, 高斯平方)<br/>→ Upsample(LDS, nd^1, +0.01*bilinear)"]
        U7 --> U8["Composite: 100% min(ssao,matAO)<br/>+ DirectAO + 动态预曝光"]
    end

    subgraph A["ash_renderer 当前实现"]
        direction TB
        A1["无全屏FlatNormal<br/>5-tap 1.5% 边缘回退法线贴图"] --> A2["Scrolling(2v) → Defrag(1024槽/帧!) → Eviction"]
        A2 --> A3["PatchAlloc(1D移位 + 奇偶锁死 + 8帧锁死geo)"]
        A3 --> A4["Emissive(CDF) → LightSample(128总/无RIS)<br/>→ Estimation(stride=3 R2塌缩 + 0.6双余弦 + 读b14!)"]
        A4 --> A5["BounceAlloc(rank1/2) → SpatialFilter(步长写死1v)<br/>→ TemporalFilter(默认关, 上限0.5)"]
        A5 --> A6["ScreenGuide((1,1)) → ScreenGather(2x2死码+早退cov=0)<br/>→ ScreenTemporal(alpha=0.10 递归糊化)<br/>→ Denoise(3~4遍 [1,2,4,8], 线性指数)<br/>→ Upsample(0.5px偏+nd^8+单点回退)"]
        A6 --> A7["Composite: 35% micro_ao + cov<1漏蓝天<br/>+ AutoWB洗灰 + 双槽半速曝光"]
    end
```

---

## 三、全链路关键公式与默认参数逐项对照总表

| 维度 | Unity 6000.7.0f1（默认 Medium；`L / M / H / U`） | `ash_renderer`（默认 Medium；`L / M / H / U`） | 差异定性 |
|---|---|---|---|
| **每级分辨率 `res`** | `16 / 32 / 48 / 64`（随档升级，128m 下最细 `1.0 / 0.5 / 0.333 / 0.25m`） | 恒为 `32`（`0.5m`，仅 `y < 6m` 矮室内缩至 `0.25m`，Sponza `y=12.5m` 未命中） | High/Ultra 体素粗 1.5×~2×（体积 8×） |
| **滚动步长 / 级联半径** | `1 voxel`；`v·(res/2 - 0.5)`（`7.75m @ 0.5m`） | `2 voxel`；`v·(res/2 - 1.5)` + `0.88R` 抖动起点（全精度 `6.38m`，室内 `3.19m`） | 最细级联全精度体积缩水 **44%** |
| **Voxel Warping** | Gautron 位置准周期正弦波，`±0.01·v`（5mm），与法线无关 | `p + n · 0.1·v`（5cm～40cm），强耦合表面法线 | 幅值大 **10 倍**；未弯曲晶格；跨通道法线不一致导致串格 |
| **Flat Normal** | 独立全屏 9-tap 二阶 NDC 外推 `2*near - far`，永不退回法线贴图 | 5-tap 固定 `1.5%` 相对深度阈值，视口内禁单边差分，失败退回法线贴图 | 边缘与掠射面全崩回凹凸法线，击穿选桶与双边权 |
| **已有 Patch 几何** | 每帧 `RandomPermute` 洗牌并无条件覆写 `_PatchGeometries` | `update_count >= 8` 后永久锁死 `patch_geometry` | 薄墙背面/暗缝锚点永不修正，丢亚体素积分 |
| **射线偏移 & `tMin`** | `0.001·v_min + bias`（`0.5mm`），`tMin = 0`；单面背面命中判无效不计分母 | `1.25cm ~ 6.0cm`（大 25~120 倍），`tMin = 2~15mm`；忽略 `front_face`/`DOUBLE_SIDED` | 既穿薄墙漏光、又会在微陷内壁时产生死黑格 |
| **半球采样 & L1 SH 核** | 均匀半球 `1/(2π)` + Ramamoorthi 卷积：$E(n) = \int L [0.25 + 0.50(\omega\cdot n)]d\omega$，`|L1|/L0 <= 2` | 余弦半球 + `0.6` 预乘：$E(n) = \int L \cdot 0.6(\omega\cdot n_p)[1 + \omega\cdot n]d\omega$，`|L1|/L0 <= 1` | 掠射反弹 **-40%/跳**、正射 **+20%**、法线贴图凹凸弱 **3.1~8.3×**、浪费 1 bit `RGBA8` |
| **多跳自查询** | 仅查最细级联未滤波 `Irradiances[0]`；不向粗级联回退 | 细级联未命中循环回退至 4m~16m 粗级联；读空间滤波后 `filtered_irradiance0` | 室外 10 万 lx 阳光借粗体素穿墙倒灌室内；多跳递归模糊 |
| **点/聚光反弹** | 每灯 16 条分层 Kronecker + 估计端 RIS（`2 / 4 / 8 / 16` 候选，只打 1 遮挡射线） | 全场 128 条（`>128` 丢灯、取模偏置）+ 无 RIS + 起点 `origin`/距离 `position` 错位 | Cascade 1+ 及 `>13.3m` 重连接 **100% 自遮挡归零** |
| **自发光采样** | 均匀选三角 + 精确重心 UV + 真实无钳制 `d²` MIS + 单面剔背 | 功率 CDF（优）但 `EMISSIVE_MIN_DIST_SQ=0.25` 写进 `pdf_nee` + 4 点均色 + `abs(dot)` + 逐通道 `min` 削顶 | `<0.5m` 能量损失 **95.8%**；高亮彩色灯削顶褪色变白；背面漏光 |
| **活跃轮转 & 收敛** | `stride = 1`（全槽必估），`updateMax = 32`；方差漂移局部自驱动；永不硬冻结 | `rotation_stride = 4/3/2/1`（预算充裕仍硬跳），`updateMax = 48`；R2 乘原帧号塌缩；`local_change` 被 `patch_global_drive` 乘零锁死 | 收敛慢 **4 倍**；Low 档 **78.5%** 半球未采即冻死；流送残影永久冻死 |
| **Defrag 整理** | `Eviction → Defrag`；每帧 `2/4/8/16` 趟 × 全池 65,536 线程 wave 前缀和即时回收 | `Defrag → Eviction`；每帧 `2/2/4/8` 波 × 512 槽（Med 仅 1,024 槽），扫满才翻页；奇偶锁步零空洞搬移 96.9% | 吞吐慢 **256 倍**（满池大位移长达 64 帧分配失败） |
| **世界滤波** | `Spatial`（`F/T/T/T`，Kronecker `4/4/6/8`，半径 `1.0·v` 可调，中心 ~35%）+ `Temporal`（默认开，`0.90~0.95`） | `Spatial`（恒开，静态 8 邻对角 `1.414·v`，`radius_cells` 未乘位移，中心仅 7.7~17.2%，跨级联不回退）+ `Temporal`（默认关，上限 `0.50`） | 中心权重过低糊化墙根暗角；`spatial_radius > 1.56` 死区 |
| **1/4 屏查表** | `2/4/8/16` 次切平面 `±1v` + 法线锥 `cosSpread=0.9` 抖动 + `rank == 0`；中心 miss 邻域救回 | 中心 miss 早退写 `cov=0`；`samples >= 2` 固定 2×2 共面插值（`2/4/8/16` 等价）；无锥抖动；不查 `rank == 0` | 曲面 16 桶折面色带；薄墙漏 bounce；室内 `cov=0` 漏室外蓝天 |
| **屏幕时域 & 去噪** | 无屏幕时域；去噪 `1/2/3/3` 遍步长 `{1,2,2,3}`（Med ±12px），高斯平方 `exp(-6931·d²/D²)` | 恒开 1/4 `screen_temporal`（`alpha=0.10` 无 MV，`3.0σ`）+ 去噪 `1/3/3/4` 遍 `[1,2,4,8]`（Med ±28px，Ultra ±60px），一次指数 `exp(-|d|/max(0.01D, 0.01))` | 滤波面积大 **5.3~14 倍**；平行断层漏光高 **25.5~226,000 倍**；`<1m` 近景糊穿 |
| **全分上采样** | LDS 3×3 缓存；精确对齐 `(0,0)`；法线权 `dot^1`；`+0.01·bilinear` 平滑兜底 | 无 LDS（24×全局读）；相对 `(1,1)` 恒偏 `0.5px`；法线权 `dot^8`；坍缩走单点最近邻 | 曲面/圆角处出现 4×4 马赛克阶梯；剪影错位 |
| **AO / 高光 / 曝光 / WB** | `100% min(ssao, matAO)` + `Direct AO`；局部反射探针 + SSR；动态 `_ExposureMultiplier` | `35% micro_ao`（地板 `0.65`）+ SSAO `0.2` 底/掠射淡出/无滤波；`outdoor_sky_gate` 仅测相机头顶；静态 `0.01` 预曝光 + 双槽半速曝光(-1.17 EV) + AutoWB 室内洗灰 | 亚体素细节洗白发飘；室内看窗外高光全灭；暖色反弹被洗成冷灰 |

---

## 四、全量缺陷与优化清单（去重汇总，按 `P0 → P1 → P2 → P3` 降序）

> 共去重收敛为 **13 项 `P0`（阻断级画质失真/数学与数据损坏 Bug）**、**12 项 `P1`（高优细节退化/漏光/收敛滞后）**、**6 项 `P2`（中优质量与性能缺口）**、**2 项 `P3`（冗余与失真注释清理）**。

### P0 级（必须优先根治，直接决定画质基线与正确性）

#### `[P0-1]` 合成端 `micro_ao` 抹掉 65% 烘焙材质 AO 与 SSAO，叠加 SSAO 掠射淡出/无空间降噪，抹杀所有亚体素微细节与接地接触阴影
- **定位**：`shaders/scene/lighting/gbuffer_composite.wgsl:166, 173-176`、`shaders/common/lighting/ibl.wgsl:185`、`shaders/scene/ssao/ssao.wgsl:148-151`、`ssao_upsample.wgsl:72-88`（对照 Unity `AmbientOcclusion.hlsl:45-47, 68-73`、`GlobalIllumination.hlsl:720`）
- **证据与根因**：
  - Unity 对 SCGI 间接漫反射与高光施加 **100%** `min(ssao, surfaceData.occlusion)`，并叠加 `directAmbientOcclusion` 压实直射/无影点光接触缝；
  - `ash_renderer` 在 `gbuffer_composite.wgsl:166` 写死 `let micro_ao = mix(1.0, min(occlusion, ao), 0.35);`，同时 `ssao.wgsl:151` 设 `max(ao, 0.2)`、`:148` 用 `smoothstep(0.05, 0.30, ndv)` 在 `< 17°` 平视地面直接淡出 SSAO，且半分辨率 12-tap IGN 无任何空间去噪。结果纯黑深砖缝（`occlusion = 0`）被强抬到 `0.65`，最强 SSAO 也只能压暗 `28%`（`>= 0.72`），家具与墙根一开 SCGI 即“发飘、没立体感”。
- **可落地优化方案**：
  1. 拆开烘焙材质 `occlusion`（毫米/厘米级微腔体）与屏幕 `ao`（近场接触）：`gbuffer_composite.wgsl:166` 改为 `let indirect_ao = occlusion * mix(1.0, ao, gi_ao_strength);`（默认 `gi_ao_strength = 0.85~1.0`，烘焙材质 AO **100% 保留**），`ibl.wgsl:185` 恢复 `let ao_local = min(occlusion, ssao);`；
  2. `SsaoSettings` 新增 `direct_ao_strength`（默认 `0.20~0.30`）调制直接光漫反射；`ssao.wgsl:148` 掠射淡出收紧为 `smoothstep(0.02, 0.12, ndv)`、采样步距改二次分布加密 `<10cm` 接触影，并在 `ssao_upsample` 增加 3×3 深度法线双边去噪消除 IGN 麻点。

#### `[P0-2]` L1 SH 双重余弦预乘（`a=b=0.6`）导致掠射反弹每跳失能 40%、法线贴图凹凸弱 3.1~8.3 倍、浪费 50% `RGBA8` 精度，且全仓存在 4 套不统一 SH 核
- **定位**：`shaders/common/gi/sampling.wgsl:13-14, 130-142`、`shaders/common/gi/compression.wgsl:9, 49-71`、`shaders/common/gi/lookup.wgsl:84-89`、`shaders/scene/ibl/global_probe.wgsl:46-65`、`shaders/scene/gi/cache/patch_alloc.wgsl:78-84`（对照 Unity `Estimation.compute:104-144`、`Common.hlsl:39-120`、`IrradianceCompression.hlsl:16-34`、`GlobalProbe.compute:26-47`）
- **证据与根因**：
  - `sampling.wgsl` 余弦半球采样（`pdf = cosθ_p / π`）后乘 `0.6π`，NEE 显式乘 `0.6 * cos_n`，等效求值核为 $E_{\text{ash}}(n) = \int L(\omega)\cdot 0.6(\omega\cdot n_p)[1+(\omega\cdot n)]d\omega$：
    - 平坦表面（$n = n_p$）：掠射角损失 **37%~40%/跳**（2 跳剩 `36%`，3 跳剩 `21.6%`），正对方向反超 **+20%**；
    - 掠射间接光扫过砖墙法线贴图（$\omega\cdot N = 0.1 \sim 0.25$）时，因 $\mathbf{L}_1$ 已预乘平面余弦，凹凸明暗对比度比 Unity Ramamoorthi 核 $0.25 + 0.50(\omega\cdot n)$ 弱 **3.1 倍～8.3 倍**；
    - $\|L_1\|/L_0 \le 1.0$ 却按 `[-2, 2]` 编码进 `RGBA8`，浪费 1 bit 精度，且 `0.5` 量化为 `128/255` 在 `screen_temporal` IIR 环内持续累加正向漂移；
    - `Patch`（$0.6\mu(1+\mu)$）、`GlobalProbe`（$0.25+0.5\mu$）、`SH-L2` 兜底（$\approx\mu$）、`patch_alloc` 截断种子（$1.0\pi L_0$ 虚高 67%）四者口径撕裂；`lookup_eval` 还漏了 `max(..., 0.0)` 裁负。
- **可落地优化方案**：
  1. **对齐 Unity 均匀半球 + 标准 Ramamoorthi 辐照度 SH 投影**（零 `1/cos` 地平线爆炸！）：
     - 半球主射线改用 `uniform_hemisphere_sample`（`pdf = 1 / TWO_PI`）：`l0 += L * (0.5 * PI); l1 += L * (PI * dir);`；
     - NEE（点光与自发光，MIS 的 `pdf_hemi` 同步改为 `1 / TWO_PI`）：`l0 += contrib * 0.25; l1 += contrib * (0.5 * dir);`；
     - 与 `global_probe.wgsl`、`patch_alloc` 种子、`compression.wgsl`（`[-2, 2]` 满量程 256 级）实现**全仓唯一 SH 口径统一**；
  2. `compression.wgsl` 零点改为精确可表示码点 `L1_ZERO_CODE = 128.0 / 255.0` 消除 IIR 零点漂移；`lookup_eval` 补 `max(..., vec3f(0.0))`（或进一步在 `scgi_evaluate` 升级 Geomerics 非线性 L1 重建，兼得零负瓣与更锐利法线贴图立体感）。

#### `[P0-3]` 5-tap 固定 `1.5%` 阈值 `flat_normal` 在视口内部禁单边差分，导致所有几何轮廓与掠射墙面崩回法线贴图、跨矮台阶造 45° 伪法线
- **定位**：`shaders/common/gi/cell.wgsl:21, 178-226`、`shaders/common/gi/compression.wgsl:17-34`、`shaders/scene/gi/cache/patch_alloc.wgsl:205-221`、`shaders/scene/gi/screen/screen_guide.wgsl:73-81`、`upsample.wgsl:54-62`（对照 Unity `URP/FlatNormalResolution.compute:35-115`）
- **证据与根因**：
  - `cell.wgsl:191-215` 仅在视口最外 1 像素（`uv.x < texel.x`）允许单边差分；内部 99.8% 像素只要左右/上下任一侧深度差 `> 1.5%` 即返 `0`，立即回退 G-buffer 带凹凸贴图的 `normal_raw`；掠射走廊墙面天然超 `1.5%` 整片崩毁，`< 1.5%` 细台阶/线脚被中心差分横跨算出 45° 伪法线。同时 `upsample.wgsl` 每全屏像素重复做 4 次 `mat4` 反投影。
- **可落地优化方案**：
  - 按 Unity `FlatNormalResolution.compute:35-115` 升级为 **9-tap 二阶 NDC 深度线性外推单边择优**（Reverse-Z 下平面 NDC 深度同样严格线性：`extrap = 2 * d_near - d_far`，取 `|d0 - extrap|` 更小的一侧做单边差分），并抽为轻量全分辨率 `flat_normal_resolve` Pass 写入 `RGBA8_SNORM` 纹理供 `patch_alloc`、`screen_guide`、`upsample` 全链复用（仅当正负近邻全为天空的 1px 孤立细丝才回退 `normal_tex`）。

#### `[P0-4]` `patch_alloc.wgsl` 满 8 帧后永久锁死 `patch_geometry`，酿成薄墙背面/暗缝永久死黑块、穿墙漏光与体素方块锯齿
- **定位**：`shaders/scene/gi/cache/patch_alloc.wgsl:245-272`（对照 Unity `URP/PatchAllocation.compute:56-103, 151-167`）
- **证据与根因**：
  - Unity 通过 Kensler `RandomPermute` 洗牌并**每帧覆写已有 Patch 的 `_PatchGeometries`**，持续在可见表面上做亚体素蒙特卡洛空间积分；
  - `ash_renderer` 在 `update_count >= 8` 后永久锁死 `patch_geometry`，却在 `:270-271` 无条件刷 `heartbeat` 与 `rank = 0`。一旦薄墙背面 bounce 槽、暗缝角落或移动物体身后的旧墙先建槽，正面可见后射线起点仍永久困在墙内/背面，形成永不自愈的 0.5m~2m 死黑块或穿墙漏光。
- **可落地优化方案**：
  - 复用同帧纪元锁 `if (atomicExchange(&cell_marks[cell], epoch) != epoch)`，在 `existing != INVALID_PATCH` 分支每帧将 `patch_geometry[existing]` 刷新为当帧随机获胜可见像素的 `(p, n)`（配合 2D `RandomPermute` 替换 1D 扫描线移位；若新旧点沿法线位移 `> 0.2 * voxel` 则顺带将 `update_count` 回退至 `min(update_count, 4u)` 加速动态物体重收敛）。

#### `[P0-5]` 级联过渡带奇偶帧播种 `(frame & 1)` 与 `seed_subsample` `(frame*7)%16` 模 2 锁死，31.9% 体积内全部奇像素列（含 `(1,1)` 参考点）永久不播细级联
- **定位**：`shaders/scene/gi/cache/patch_alloc.wgsl:233-235` + `shaders/common/gi/lookup.wgsl:98-100` + `shaders/scene/gi/screen/screen_guide.wgsl:36`
- **证据与根因**：
  - 因 `7` 为奇数、`16` 为偶数，`((frame * 7) % 16) % 2 == frame % 2` 恒成立！偶帧（播细级联）只能采偶数列 `x ∈ {0, 2}`；奇帧（在占级联球体积 **31.9%** 的 `[0.88R, 1.0R]` 强制改播 `cascade + 1`）独占奇数列 `x ∈ {1, 3}`——恰好包含 `screen_guide` 唯一默认参考点 `(1, 1)`！导致细柱、门框与过渡带奇列永久缺细级联播种与心跳。
- **可落地优化方案**：
  - 将 `patch_alloc.wgsl:234` 的 `(push.frame_index & 1u) == 1u` 改为与 `resolve_cascade_dithered` 同分布的 `gi_ign(vec2f(low_coord), push.frame_index) < t`（或 `((low_coord.x ^ low_coord.y ^ (push.frame_index >> 4u)) & 1u) == 1u`），彻底解耦 16 帧子像素周期与级联选择。

#### `[P0-6]` 局部点/聚光重连接射线 `to_hit`/`dist` 算自 `position` 却从抬升的 `origin` 发射，导致 Cascade 1+ 与 `>13.3m` 处局部光 GI 反弹 100% 自遮挡归零
- **定位**：`shaders/scene/gi/estimate/estimation.wgsl:290-302`（对照 Unity `Estimation.compute:168, 251`、`PathTracing.hlsl:239-266`）
- **证据与根因**：
  - `to_hit = record.hit_pos.xyz - position`，但遮挡射线从 `origin = position + normal * ray_offset`（`1.25cm ~ 6.0cm`）发出且 `tmax = reconnection_distance - 0.02`。只要 `ray_offset * cos_n > 0.02m`（**全部 Cascade 1/2/3 及 Cascade 0 距相机 `>13.3m`**），`origin` 到目标 VPL 表面的真实距离小于 `tmax`，射线直接撞上目标面自身被误判 100% 遮挡！同时该射线排在廉价 `cos_bounce`/`window` 判定之前，白耗大量无效光追。
- **可落地优化方案**：
  - 重连接方向与距离统一以 `origin` 为起点（`to_hit = record.hit_pos.xyz - origin`），先完成 `plane_distance`、`cos_n`、`cos_bounce`、`window` 全部 ALU 剔除，最后才以 `tmax = reconnection_distance * 0.999 - 0.002`（或核对 `(instance_slot, primitive)`）发射遮挡射线。

#### `[P0-7]` BLAS 强制绑最粗已驻留 LOD（LOD 3）而 `ObjectRecord` 默认写 LOD 0，导致带 `LodGroups` 的实体光追三角形索引跨网格错读
- **定位**：`crates/ash_scene/src/mechanism/assets/lod_groups.rs:150-161`、`src/driver/upload/row_scan.rs:188, 342-377`、`shaders/common/ray_tracing/raytracing.wgsl:77-109, 119-133`（对照 Unity `SurfaceCacheWorldAdapter.cs:325-336`）
- **证据与根因**：
  - 默认 `floor_anchor = false` 时，`scan_mesh_legs` 上传全部 `levels[0..=3]` 且 `ensure_object_record` 把 **LOD 0** 的 `(first_index, index_count, vertex_base)` 写入 `objects[slot]`；但 `LodGroups::blas_asset_id` 倒序取最粗已驻留变体（**LOD 3**）建 BLAS 写入 TLAS！硬件求交返回 LOD 3 的 `primitive_index`，`hit_geometry`/`hit_alpha_sample` 却去读 LOD 0 的索引/顶点缓冲，位置、法线、UV 与 AlphaTest 全错；即便开 `floor_anchor=true`，粗简化网格也与近景 LOD 0 G-buffer 表面错位数厘米引发自遮挡黑斑。
- **可落地优化方案**：
  - 对齐 Unity 优先对 **LOD 0**（或最细已驻留档）建 BLAS；并在 `ObjectRecord`（或专用 `rt_geometry_table[slot]`）中强制锁死“TLAS 绑定的 `blas_asset_id` === `hit_geometry` 解包使用的 `(first_index, index_count, vertex_base)`”绝对同源。

#### `[P0-8]` 稳态轮转 `effective_stride > 1` 未除以步长即用 `gi.frame.x` 算 R2 序列下标，发生数论共振塌缩致 Low 档冻结前 78.5% 半球未采样（附哈希常数拼写错误）
- **定位**：`shaders/scene/gi/estimate/estimation.wgsl:491-503`、`shaders/common/gi/sampling.wgsl:23, 44-86`（对照 Unity `Estimation.compute:466-479`、`Sampling/Hashes.hlsl:8`）
- **证据与根因**：
  - `sample_offset = samples * (gi.frame.x + warmup)` 在跳帧轮转（Low=4, Med=3, High=2）时按步长 `+4`/`+8` 跳采 R2 序列；因 $4\alpha_0 \equiv 0.0195 \pmod 1$、$16\boldsymbol{\alpha} \equiv (0.078, 0.117) \pmod 1$，Low 档在 48 帧冻结前 `u.x` 仅扫过 `21.5%`（**78.5% 半球仰角从未采到**），High 档在二维环面聚类重复打近似方向；
  - 同文件 `sampling.wgsl:23` 将 Skeeto `low_bias_hash_32` 常数 `0x21F0AAADu` 少写一个 `A` 成 28 位 `0x21F0AADu`。
- **可落地优化方案**：
  - `turn_index = select(gi.frame.x, gi.frame.x / effective_stride, !is_priority && effective_stride > 1u)`（或直接用累积 `old_count` 连续递增下标）保证 R2 序列逐号不漏；将 `sampling.wgsl:23` 修正为 `0x21F0AAADu`；并同步将 Med/High 稳态 `rotation_stride` 降为 `1`（见 `[P1-5]`）。

#### `[P0-9]` 双边平面距离权重用一次指数 `exp(-|d|/s)` + `1cm` 近景地板，平行深度断层漏光高 25.5~226,000 倍且近景 `<1m` 细节被糊穿
- **定位**：`shaders/common/gi/compression.wgsl:38-45`、`shaders/scene/gi/screen/denoise.wgsl:50`、`upsample.wgsl:91`（对照 Unity `ScreenResolveDenoising.compute:64-66, 108-109`、`ScreenResolveUpsampling.compute:113-115, 173-174`）
- **证据与根因**：
  - 在 $3s$（10m 处 30cm 平行柱/墙断层）处，Unity 高斯平方 $\exp(-0.6931\times 9) = 0.00195$，`ash` 一次指数 $\exp(-3) = 0.0498$（高 **25.5 倍**）；$5s$ 处高 **22.6 万倍**；且 `max(cam_dist * 0.01, 0.01)` 在相机靠近 `<1m` 看细节时不再收紧，直接糊穿厘米级雕刻。
- **可落地优化方案**：
  - 将平面权重改为 Unity 同款高斯平方 `let d_norm = plane_distance * inv_scale; exp(-0.6931472 * d_norm * d_norm)`，距离地板从 `0.01`（1cm）下调至 `1e-4`（0.1mm 仅防除零）。

#### `[P0-10]` 体积内缓存未命中或空邻居压低 `coverage < 1.0`，合成端直接把 100% 未门控室外晴空 `ibl.diffuse` 与晴空高光捅进暗室
- **定位**：`shaders/scene/gi/screen/screen_gather.wgsl:205-219`、`denoise.wgsl:83-85, 109`、`upsample.wgsl:108-109, 154`、`shaders/scene/lighting/gbuffer_composite.wgsl:168, 171-190`（对照 Unity `ScreenResolveLookup.compute:40-48, 144-147`）
- **证据与根因**：
  - `coverage` 混装了“Volume 外缘淡出”与“内部未命中空洞”；`denoise`/`upsample` 把空邻居计入 `attempted_weight` 压低 `cov`；合成端 `mix(ibl.diffuse * ao * occlusion, replacement, cov)` 与 `if (so_strength > 0.0 && cov > 0.0)` 在室内出现任何 `cov < 1` 像素时，直接灌入未乘 `outdoor_sky_gate` 的 100% 露天晴空漫反射与晴空镜面高光，在暗室墙角/柱边爆出亮蓝闪斑。
- **可落地优化方案**：
  - `denoise`/`upsample` 对 `sample_l0.w == 0` 的内部空邻域严格跳过不计入 `attempted_weight`（只对有效邻域归一化，保持体积内 `coverage == outer_volume_fade == 1.0`）；`gbuffer_composite.wgsl:171` 将 `outdoor_sky_gate` 提到 `cov > 0` 外保护室内极少数全空像素不漏室外晴空漫反射与高光。

#### `[P0-11]` 动态物体连续移动时 `patch_gate_on` 冻结 1m 外所有已收敛面片 + 丢弃旧位置脏球 + 全屏 16 帧 `strong_boost` 强噪闪烁
- **定位**：`shaders/scene/gi/estimate/estimation.wgsl:471-477`、`emissive_plan.wgsl:23-39`、`crates/ash_render_features/src/gi/passes/scheduler.rs:323-403`、`config/gate.rs:513-545`（对照 Unity `SurfaceCacheWorld.cs:785-788`、`Estimation.compute:82-98`）
- **证据与根因**：
  - 物体移动时 `emissive_plan` 仅按移动后新位置建半径 `+1.0m` 脏球（丢旧位置）；`estimation.wgsl:471-477` 将脏球内 `old_count` 归零致单帧裸噪沸腾，而**脏球外所有 `old_count >= 48` 面片直接 `return;` 冻结不更新**！同时任何小物件微动触发 `strong_global`，将全屏 `screen_temporal_alpha` 拉至 `0.50` 维持 16 帧。
- **可落地优化方案**：
  - 删除 `estimation.wgsl:474-476` 对脏球外面片的硬 `return;`，脏球内改为温和回退 `old_count = min(old_count, 8u)`（并记录移动前旧位置包围球）；`model_only` 小范围变换不触发全屏 `strong_global`。

#### `[P0-12]` 密闭室内判据（仅测相机头顶 64 射线）误冻结“室内/拱廊看窗外阳光”且 `GiEnvKey` 漏检 `ibl_enabled`/`ibl_intensity`/`sky_uniform`
- **定位**：`shaders/scene/gi/estimate/estimation.wgsl:726-736`、`crates/ash_render_features/src/gi/passes/scheduler.rs:208-214`、`config/gate.rs:88-112, 484-511`、`gbuffer_composite.wgsl:160, 313`
- **证据与根因**：
  - 相机站在带顶棚房间或 Sponza 一楼拱廊下看阳光中庭时，头顶 64 射线全撞天花板 → `enclosed_indoor = true` 把传给冻结门控的太阳方向/颜色清零并关 `env_bake`，导致旋转太阳或切换昼夜时窗外中庭 GI 永久冻结！
  - `GiEnvKey` 漏掉 `ibl_enabled`/`ibl_intensity`/`sky_uniform`，静止态调 IBL 参数不刷新；此外 `ibl_enabled == 0` 时合成端一刀切丢弃全部 SCGI 人工光反弹，宿主却照常全速空跑 18 步光追。
- **可落地优化方案**：
  - `GiEnvKey` 补全 `(ibl_enabled, ibl_mode, ibl_intensity, sky_uniform)`；冻结门控禁止用 `enclosed_indoor` 屏蔽太阳/环境变更（交由已有逐 patch `stats.mean.w` 保护真正暗室格）；`gbuffer_composite.wgsl` 在 `ibl_enabled == 0` 时仍按 `cov` 将 SCGI 替换常量 `ambient`。

#### `[P0-13]` `Frozen` 静态收敛冻结每帧抹空 `submitted_gi`，导致稳态场景 `gi_census` / `gi_estimate_probe` 恒报 `"not_ready"`
- **定位**：`crates/ash_render_features/src/gi/gi_feature.rs:183-185, 405-415`、`resources/table_schema.rs:146-151`、`port/census.rs:101-109`、`port/estimate_probe.rs:120, 251-259`、`port/stats.rs:94-97, 529-535`
- **证据与根因**：
  - 静止 48 帧（0.8s）切入 `Frozen` 后跳过录制，`on_frame_begin` 清空 `submitted_gi`，导致稳态下所有核心 BRP 诊断探针直接失效。
- **可落地优化方案**：
  - `SurfaceCacheTable` 保留 `last_full_gi: Option<SubmittedGiFrame>`（仅在关档/重建/卸载/重置时清空），`census`/`stats`/`estimate_probe` 在冻结态读取 `last_full_gi` 与 `scgi.irradiance_image()` 并附 `"frozen": true`。

---

### P1 级（高优细节提升、去糊止漏与动态收敛）

#### `[P1-1]` 屏幕与世界三重过度模糊：`DENOISE_STEPS=[1,2,4,8]`（面积大 5.3~14 倍）+ 1/4 `screen_temporal`（`alpha=0.10` 无 MV 递归双线性）+ 世界 `spatial_filter` 中心权重过低且回灌多跳
- **定位**：`crates/ash_render_features/src/gi/passes/screen_chain.rs:17`、`config/quality.rs:55, 83`、`shaders/scene/gi/screen/denoise.wgsl:60`、`screen_temporal.wgsl:80-210`、`config/gate.rs:409`、`shaders/scene/gi/filter/spatial_filter.wgsl:52-64, 102, 122-128`、`estimation.wgsl:154-155`（对照 Unity `ScreenResolveDenoising.compute:29-101`、`SpatialFiltering.compute:35-68`、`SurfaceCache.cs:687-761`）
- **优化方案**：
  1. `DENOISE_STEPS` 对齐 Unity 防振铃小步长 `[1, 2, 2, 3]`，高斯核收紧为 `[1.0, 0.5, 0.25]`，Medium 默认降为 `2` 遍（Ultra `3` 遍）；
  2. `screen_temporal` 稳态 `BASE_SCREEN_TEMPORAL_ALPHA` 从 `0.10` 升至 `0.25~0.35`、方差盒从 `3.0σ` 收紧为 `1.5σ`、`l1_scale` 放宽至 `<= 2.0`（或开启世界侧 `temporal_filter` 并将平滑权重上调至 `0.65~0.92` 以减轻屏幕端糊化压力）；
  3. `spatial_filter.wgsl` 归一化对角步长并真实乘 `clamp(radius_cells, 0.0, 2.5)`，中心 `self_weight = 1.0`、8 邻总权降至 `2.0`（中心占比从 `7.7~17.2%` 恢复至 `>= 33%`），越出级联外球时回退查 `cascade + 1`；
  4. **彻底切断 `estimation.wgsl:154` 读取 `filtered_irradiance0`（`b14`）的反馈环**，多跳恒读未空间滤波的乒乓主缓冲 `b3/b4`。

#### `[P1-2]` `screen_gather.wgsl` 缺失锥形法线抖动与 `rank==0` 过滤、`lookup_samples` 高档死码；`upsample.wgsl` 半像素错位、`nd^8` 曲面断裂与单点赢家通吃
- **定位**：`shaders/scene/gi/screen/screen_gather.wgsl:67-92, 205-288`、`screen_guide.wgsl:32-53`、`upsample.wgsl:65-164`（对照 Unity `ScreenResolveLookup.compute:53-141`、`ScreenResolveUpsampling.compute:107-178`）
- **优化方案**：
  1. `screen_gather` 改对齐 Unity：中心 `reference` 仅作 `0.01` 保底（中心 miss 不早退），按真实 `push.samples`（2/4/8/16）执行切平面准随机偏移 + `cosSpread ≈ 0.90~0.94` 锥形法线抖动（消除曲面 16 桶折面带与 45° 斜面阶跃），抖动样本强制校验 `(state & 0xFFu) == 0u`（`rank == 0`）阻断薄墙背面 bounce 漏光；
  2. `upsample.wgsl:68` 对齐 `(1,1)` 子像素中心 `low_pos = (vec2f(pixel) - vec2f(1.0)) * 0.25`（或统一与 Unity 对齐 `(0,0)` 子像素 `vec2f(pixel) * 0.25`），专用上采样法线权重从 `nd^8` 降至 `max(0, dot)`（`nd^1`~`nd^2`），对有效邻域加 `+ 0.01 * bilinear[i]` 平滑兜底取代硬跳变 `best_low`。

#### `[P1-3]` 忽略 `hit.front_face`/`DOUBLE_SIDED` + 25~120× 过大射线偏移 + 10× 法线体素偏置 + 多跳向 4m~16m 粗级联回退（穿薄墙漏光与死黑格根源）
- **定位**：`shaders/scene/gi/estimate/estimation.wgsl:65-73, 122-166, 178-186`、`light_sampling.wgsl:94-100`、`shaders/common/gi/cell.wgsl:23, 108-110`（对照 Unity `PathTracing.hlsl:24-31, 478-492`、`PatchUtil.hlsl:178-211`）
- **优化方案**：
  1. 接入 `valid_face = hit.front_face || double_sided`：单面背面命中判无效从 `valid_samples` 分母剔除（全无效则保历史），同步在 `light_sampling` 跳过背面 VPL；
  2. 补齐背面剔除与 `[P0-7]` LOD 0 BLAS 后，将 `gi_ray_origin_offset` 从 `1.25~6.0cm` 压回 `1mm ~ 10mm`（`ray_tmin` 降至 `0.5mm`）；
  3. 将 `voxel_warp_position` 从 `p + n * 0.1 * voxel` 替换为 Unity 同款仅依赖位置的 Gautron 准周期正弦波（`±0.01 * voxel`，CPU `volume.rs` 同步镜像）；
  4. `cache_evaluate` 禁止跨多级无约束回退粗级联（仅允许交界带回退一级且须校验粗 Patch 真实位置 `plane_dist <= 0.5*fine_voxel && dist <= 1.5*fine_voxel`；细级 `update_count == 0` 新槽允许过渡沿用合法邻近粗级防 1 帧闪黑）。

#### `[P1-4]` 自发光 `<0.5m` 距离钳制污染 MIS `pdf_nee`（近场丢失 95.8% 能量）、4 点均值丢贴图细节、单面背漏、逐通道削顶褪色
- **定位**：`shaders/scene/gi/estimate/estimation.wgsl:56, 245-263, 358-388`、`emissive_build.wgsl:64-110`（对照 Unity `PathTracing.hlsl:378-446, 519-530`）
- **优化方案**：
  1. `pdf_nee` 与 NEE 几何项改用真实未钳制 `d²`（仅 `1e-6`/`1e-4` 防除零），只在最终单样本贡献后走保色 `gi_clamp_radiance`；`emissive_build:106` 与 `estimation.wgsl:245` 的 `min(..., 30000)` 同步改为保色 `gi_clamp_radiance`；
  2. 在 `EmissiveTriangle` 预留位打包 `(object_slot, (tri_idx << 1) | double_sided)`：单面材质拒背面发光，NEE 采精确重心 UV 并与直中 MIS 共享 `record.emissive.w / total_flux`；三角形采点改用 `secondary.xy` + Unity 无 `sqrt` `MapUnitSquareToUnitTriangle`。

#### `[P1-5]` High/Ultra 未随档升级 `volumeResolution`（锁死 `32`）、`rotation_stride=3` 强制跳过 66.7% 槽、`SCROLL_VOXEL_STEP=2` 缩水 44% 体积与焦点 12~30m 阶跃跳变
- **定位**：`crates/ash_render_features/src/gi/config/quality.rs:7-89`、`config/volume.rs:27, 48-55, 162-186, 380-417`、`passes/estimation.rs:125`（对照 Unity `SurfaceCacheGIVolumeOverride.cs:209-245`、`SurfaceCache.cs:885-963`）
- **优化方案**：
  1. `QualityPreset` 纳入 `res`（或 `voxel_min`）：如 High `48`/`0.33m`、Ultra `64`/`0.25m`（变化时复用已有表热重建），Low 档同步关闭 `multi_bounce`/`spatial_filter`；
  2. 将 Medium/High 的 `rotation_stride` 降为 `1`（仅超 `budget` 时由 `budget_stride` 自动介入），使 48 帧收敛速度提升 **3 倍**；
  3. 恢复 `SCROLL_VOXEL_STEP = 1` 与 `cascade_radius = v * (res * 0.5 - 0.55)`（抖动带收窄至 `[0.93R, 1.0R]`），并将 `resolve_volume_focus` 改为 C⁰ 连续距离钳位消除 12~30m 阶跃。

#### `[P1-6]` 局部点/聚光灯表固定 128 条（`>128` 丢灯 + 取模偏置 + 无分层）且缺失 RIS 蓄水池重采样
- **定位**：`shaders/scene/gi/estimate/light_sampling.wgsl:37-59`、`estimation.wgsl:608-624`、`settings.rs:44`、`table_schema.rs:67`、`scheduler.rs:402`（对照 Unity `PunctualLightSampling.compute:40-102`、`Estimation.compute:215-324`）
- **优化方案**：
  - 扩表或按 `min(light_count * samples_per_light, capacity)` 帧旋转覆盖全灯并在同灯内用 QMC 分层；同步将 `GI_PARAM_RANGES.light_samples` 与缓冲容量对齐；
  - 在 `estimation.wgsl` 补齐 `M=4/8` 无射线开销的纯算术 **RIS 蓄水池重采样**，仅对胜出 1 候选发射重连接遮挡射线（射线数 0 增加，多灯方差直降一个数量级）。

#### `[P1-7]` `estimation` 局部方差漂移被 `patch_global_drive` 乘零锁死（9.55s 滞后与流送残影永久冻死），且历史种子用 5% NDC 深度差 + `update_count=3` 失预热
- **定位**：`shaders/scene/gi/estimate/estimation.wgsl:451-455, 684-698`、`eviction.wgsl:84`、`patch_alloc.wgsl:102-125, 297`（对照 Unity `Estimation.compute:78-137`、`URP/PatchAllocation.compute:174-209`）
- **优化方案**：
  1. 解开高显著性局部漂移封锁（`rel_drift > max(0.35, rel_sigma * 2.5)` 时自主降至 `short_hysteresis`），方差改回 Welford 无偏式；`eviction.wgsl:84` 统计 `wg_converged` 额外要求 `short_mean` 与 `irradiance` 相对偏差 `<= 0.15`，防带残影提前冻死；
  2. `patch_alloc.wgsl:115` 改用已加载的 `prev_guide_pos.xyz` 做世界空间切平面校验，历史种子初始 `update_count` 升至 `12`（对齐 Unity `updateMax/2`）消除移镜首帧 40% 噪点翻腾。

#### `[P1-8]` `AutoWB` 强开 `ColorScope` 且在白天室内洗灰 SCGI 暖色反弹；自动曝光双槽独立状态半速（8.6s）+ 30Hz 闪烁 + 室内 -1.17 EV + 切场景不复位 `key`
- **定位**：`crates/ash_render_base/src/post/config/auto_wb.rs:142-160`、`shaders/post/present_tonemap.wgsl:50-56`、`post/resources/exposure_buffers.rs:108-117`、`shaders/post/exposure.wgsl:64-109`、`ash_scene/src/content/camera.rs:172, 227-233`
- **优化方案**：
  1. `AutoWB` 改为按需内部 8Hz 测光不篡改用户 `ColorScopeSettings.enabled`，引入 `outdoor_factor` 门控与温和默认限幅（防室内洗灰 SCGI 色渗），并将 `wb_gain` 移至 ACES 之前的线性域执行；
  2. `ExposureTargets.states` 改为单份跨帧共享 `DeviceStorage`（配 `FrameRings` 只读镜像）彻底根除 30Hz 奇偶分叉与半速漂移；`cs_adapt` 剔除最高 5%/最低 10% tile 防亮窗压黑；场景卸载/加载时复位自动 `ExposureSettings.key` 并分离用户手动覆盖。

#### `[P1-9]` `Defrag` 单帧吞吐仅 1,024 槽（慢 Unity 256 倍）且零空洞区仍奇偶洗牌搬移 96.9% 活槽；`eviction` 误测 `multi_bounce` 致过期槽双倍驻留 480 帧
- **定位**：`shaders/scene/gi/cache/defrag.wgsl:98-146`、`eviction.wgsl:62-70`、`passes/frame_draw.rs:134-142`、`passes/scheduler.rs:412`（对照 Unity `Defrag.compute:51-97`、`Eviction.compute:35-48`）
- **优化方案**：
  1. `defrag.wgsl` 用 256 元 `var<workgroup>` 前缀和替代奇偶两次 `atomicAdd`（零空洞时零字节搬移且严格保序），翻页后同帧剩余波早退；高水位/滚动大释放帧自动提升 `defrag_waves` 至 `16~32`；
  2. `eviction.wgsl:62` 将 `(gi.frame.z & 1u)` 修正为 `gi.ring.w != 0u`（`bounce_alloc` 开关），并默认收紧二跳离屏建槽 `rank <= 1`。

#### `[P1-10]` `outdoor_sky_gate` 仅测相机头顶造成“室内看窗外高光全灭 / 室外看室内倒灌蓝天”，且透明物体在室内裸吃室外晴空 IBL
- **定位**：`shaders/scene/gi/estimate/estimation.wgsl:726-736`、`shaders/scene/lighting/gbuffer_composite.wgsl:176-187`、`shaders/scene/transparent/transparent_forward.wgsl:108-140`
- **优化方案**：
  - 用每个 Patch 已统计的 `sky_hit_share`（`stats.mean.w`）随屏幕链输出**逐像素天空开放度**替代全局相机头顶标量；在 `transparent_forward.wgsl` 绑定只读 GI 缓存表做 1 次 O(1) 查表，让室内玻璃/透明物获得正确的局部 SCGI 与高光遮蔽。

#### `[P1-11]` 三大调参旋钮名不副实（`lookup_samples` / `spatial_radius` / `light_samples`）及多处配置范围/初值失配
- **定位**：`settings.rs:42-47`、`quality.rs:38-89`、`uniforms.rs:219`、`spatial_filter.wgsl:102, 124`、`screen_gather.wgsl:224`、`estimation.wgsl:414-417`
- **优化方案**：
  - 结合 `[P1-1]`、`[P1-2]`、`[P1-6]` 让三大旋钮在 shader 中真实生效且范围与缓冲容量一致；`initial_uniforms_for` 改引 `UPDATE_MAX (48)` 常量消除 `32 vs 48` 漂移；修复 `short_hysteresis` 被 `min(h, 0.75)` 削平问题。

#### `[P1-12]` 调试视图 4/5/7 将 Volume 内空洞（`INVALID_PATCH`）误涂为健康鲜绿色，视图 10 吞掉 `NaN` 且缺少滤波后世界辐照度视图
- **定位**：`shaders/scene/gi/debug/patch_view.wgsl:86-90, 163-189, 213, 257-275`、`shaders/common/gi/debug.wgsl:154-167`（对照 Unity `Debug.compute:146-185`）
- **优化方案**：
  - 视图 4/5/7 入口统一对 `INVALID_PATCH` 返回暗底 `0.08`；视图 10 先判 `NaN`/`Inf` 标品红/纯绿告警色再裁负；复用 `scgi_stable_guide_normal` 修正 `patch_view.wgsl:86` 边界越界读；将视图 4/13 重复项之一升级为滤波后世界辐照度（按着色法线求值）视图；视图 15 补 `display_to_linear`。

---

### P2 级（画质细节打磨、性能与诊断准确度）

1. **`[P2-1]` 间接漫反射缺菲涅尔 `(1 - f_env)` 扣减、间接高光遮蔽口径不一致 & 静态 `0.01` 预曝光量纲错位 100×**：
   - `gbuffer_composite.wgsl:167, 179-198` & `reflection_composite.wgsl:150-155`：漫反射环境项乘 `max(1 - ibl.f_env, 0)` 防掠射近 200% 发白；统一翻正 `no_v` 与展宽粗糙度输入 `ibl_local_specular_occlusion`；`screen_temporal`/`denoise` 中 `L1_ZERO_EPSILON` 与 `pad` 乘 `GI_PRE_EXPOSURE` 对齐物理量纲，并逐步将自动曝光 `state[0].y` 接入动态预曝光防暗室 FP16 次正规数色带。
2. **`[P2-2]` 命中材质 `<2m` 采 `mip=0` 噪点大、缺 `0.97` 反照率物理上限、二跳太阳阴影缺几何面终结器保护 & `environment_radiance` 采 GGX Mip 1**：
   - `estimation.wgsl:94, 188, 208, 216-223` & `light_sampling.wgsl:106, 120`：命中漫反射 Mip 改为 `clamp(2.0 + log2(max(hit.t, 0.25)), 1.5, 6.0)`（`raytracing_alpha` 改为 `0..2` 防细网糊穿）；`diffuse_albedo` 钳顶 `0.97`；二跳太阳光加 `dot(face_normal, light_dir) > 0.0`；`environment_radiance` 改采纯净 `env_cube` Mip `0.0`；`instant_sun_share` 分母计入局部光与自发光。
3. **`[P2-3]` `upsample.wgsl` 缺 LDS 共享内存缓存（24× 重复全局读）、非自发光物体移动误重建整张自发光表、`bake_plan` 误哈希 `sun_gain/sun_radius`**：
   - `upsample.wgsl` 增 `3×3` `var<workgroup>` 缓存（仅前 9 线程读并解压低分块）；`InstanceLedger` 区分自发光脏标免无效全量重建；`bake_plan.rs:220-221` 排除 `sun_gain/sun_radius`（防调太阳盘触发 IBL 重烘 + 16 帧 GI 重置），删除 `bake_draw.rs:206, 214` 两道多余计算屏障，在 `ibl_enabled` 时屏蔽无效 `ambient_color` 防误唤醒冻结门控。
4. **`[P2-4]` `GiFrameDraw::record_clear_counters` 跨帧 WAR 屏障漏掉 `AfterPostLdr` 调试视图的 `VERTEX_SHADER | FRAGMENT_SHADER` 读阶段**：
   - `crates/ash_render_features/src/gi/passes/frame_draw.rs:80-89`：首道跨帧 WAR 屏障 `src_stage` 并入 `VERTEX_SHADER | FRAGMENT_SHADER`。
5. **`[P2-5]` 控制面诊断与统计 5 处失真 + 契约测试盲区**：
   - 移除 `gi_stats.counters` 恒零死字段 `view_holes/view_deviation/view_covered`；拆开屏幕种子尝试与离屏 `bounce_alloc` 修正 `seed.accept_rate`；`scgi_low_probe` 输出物理还原 `l1_decoded` 并标注 `current/prev`；`gi_estimate_probe` 补 `update_count>=1` 粗级回退、活跃源标记与着色法线求值；`gi_census` 改用 Chebyshev `<= 0.5*voxel` 半体素界；补齐 `commands.rs` 与冻结态探针单测。
6. **`[P2-6]` 配置校验与资源小修**：
   - `volume.rs:88` 增加偶数 `res` 校验；`GI_BOUNCE_REQUEST_CAPACITY` 统一收至 `1024` 消除 75% 死区；`table.rs:514` 消除每帧 16 KiB 栈写零；`estimation.rs:8` 按 `(has_sun, lights, emissive)` 动态计算 `rays_per_sample` 释放纯室外 1.5× 样本预算；`cell_seed` 升级 3D 蓝噪声空间相位加速相邻体素误差互消；`global_probe.wgsl` 改 `16×64` 线程采 `mip 2.0`。

---

### P3 级（最简去重、死字段与规范中文注释同步）

1. **`[P3-1]` 清理死数据链与跨 crate 重复代码**：
   - 清理跨 4 个 shader 零消费的 `guide_phase`（或在 `upsample` 真正消费之）；清理 `PushScreenGather.normal_source`、`PushScreenTemporal.frame_index`、`PushDenoise.full_w/full_h`、`PushSpatialFilter.frame_index`、`GiUniforms.estimation.w` & `estimation_l.w`、`world_filter.rs` 恒为 `true` 的 `enabled` 分支；
   - `crates/ash_remote/src/features/render_settings_snapshot.rs:34-93` 直接复用 `gi::port::commands::settings_json` 与 `GiQuality::name`；`gi_feature.rs:161-177` 合并重复的 `pending_adapted_config` 回写；`patch_alloc.wgsl:299` 对称清零 `filtered_irradiance1[slot].l1x.w = 0.0`；`bake_plan.rs` 提取 `fnv1a_f32`。
2. **`[P3-2]` 订正 15+ 处失真/历史叙事中文注释与过时源码地图**：
   - 必须同步订正与现行代码直接矛盾的注释：`screen_gather.wgsl:4-5` & `screen_chain.rs:2`（蓝噪声抖动 vs 确定性 2×2）、`screen_temporal.wgsl:146`（`1.5σ` vs `3.0σ`）、`spatial_filter.wgsl:1-2, 38-51, 80`（1.0 步长/抖动/半径语义）、`temporal_filter.wgsl:34, 95`、`scrolling.wgsl:21`、`bounce.wgsl:8`、`bounce_alloc.wgsl:12`、`compression.wgsl:3-4`、`quality.rs:5, 21, 118`（九项 vs 11 项）、`gate.rs:116-122`（22 槽 vs 24 槽）、`cell.wgsl:78, 82, 111`、`volume.rs:2, 28, 297`、`exposure.wgsl:17-18`、`color_scope.rs:42`、`estimation.rs:8`；清理 `gate.rs:186, 420`、`bake_draw.rs:1, 79`、`frame_draw.rs:1, 26`、`patch_alloc.wgsl:286-289` 残留历史叙事与旧段号；同步 `.agents/docs/笔记/SCGI/README.md`。

---

## 五、六维代码审查总览与历史遗留对账

### 5.1 六维硬标准汇总

| 维度 | 判定 | 核心依据摘要 |
|---|---|---|
| **1. 没 Bug** | **需重点修复（13 P0 + 12 P1）** | 存在 L1 双重余弦能量失真、局部光重连接自遮挡归零、BLAS/ObjectRecord LOD 错读、级联奇偶模 2 锁死、R2 轮转塌缩、8 帧锁死 `patch_geometry`、5-tap `flat_normal` 回退法线贴图、`micro_ao` 35% 地板、双槽曝光分叉、`Frozen` 抹空探针等硬缺陷。 |
| **2. 没遗漏** | **存在关键机制缺口** | 缺 9-tap 二阶 NDC `FlatNormalResolution`、局部光 RIS 重采样、单面背面样本剔除与自发光单面剔背、High/Ultra `volumeResolution` 随档升级、曲面法线锥抖动与 `rank==0` 过滤、SSAO `direct_ao` 与空间降噪、动态曝光联动及透明物体 SCGI 查表。 |
| **3. 最简不冗余** | **局部冗余可收口** | `guide_phase` 跨 4 shader 死搬运、6 处未读 Push/UBO 字段、`bounce_requests` 75% 死区、`defrag` 零空洞 96.9% 奇偶空搬、`render_settings_snapshot.rs` 60 行重复 JSON、`gi_stats` 3 个恒零死计数、`bake_draw` 2 道多余屏障。 |
| **4. 分层分明** | **Rust 宿主优，Shader 与后处理有局部越层** | Rust 侧 `config → resources → passes → port → ash_remote` 单向无环极清爽；但 `estimation.wgsl` 越层塞入相机天空探针、`compression.wgsl` 混入深度重建与双边权重、`coverage` 混装外缘淡出与内部空洞、`AutoWB` 暗改 `ColorScopeSettings`、`auto_frame_scene` 跨场景污染全局 `ExposureSettings.key`。 |
| **5. 内聚解耦** | **中等（存在三处隐式契约脱节）** | ① `sampling.wgsl`（`0.6` SH）、`global_probe.wgsl`（Ramamoorthi）、`patch_alloc`（SH-L2 截断）与 `compression.wgsl`（`[-2, 2]`）四方契约脱节；② `spatial_filter` 输出 `b14` 回灌进 `estimation` 多跳物理环；③ `local_change` 强耦合于 CPU `patch_global_drive` 导致自主收敛失效。 |
| **6. 规范中文注释** | **存在 15+ 处失真注释** | 整体模块头与同步屏障注释基础扎实，但历经 12.3/17.x 迭代后，有 15+ 处核心公式与配置注释已与现行代码行为直接矛盾，且残留少量历史排障叙事与旧编号，需随重构同步纠偏。 |

### 5.2 历史 `9.10` / `12.3` 遗留对账速览
- **已彻底落地**：VRAM 常驻 SSBO（P-1）、64-tri 并行自发光 CDF（P-2）、天光采 `env_cube`（P-3）、屏幕 `@workgroup_size(8,8)`（P-4）、TLAS `ALLOW_UPDATE`（P-5）、紧凑 `active_patches` + Indirect（P-6）、1-hit 硬件太阳阴影射线（B5）、`BLEND`/`MASK` 区分（B8）、真实点/聚光接入（B7）、`oct_rotate`（S-2）、`EMISSIVE_TO_PHYSICAL` 曝光对齐（任务 C）。
- **仅折中或引发新回归**：`Q-4`（`micro_ao = 0.35` 反致细节发飘）、`Q-5`（`spatial_radius` 锁步长 1v 且 `>1.56` 死区）、`10.8 ⑥`（`lookup_samples 2/4/8/16` 全空转）、`S-1`（`Frozen` 抹空 `submitted_gi` 致探针 `not_ready`）、`9.10 B1/B2/B4/C26/R1`（图案自发光 NEE/MIS、单面背漏、多灯 RIS、`light_samples` 1024 vs 256、`estimation.w` 死槽）及 `view_holes/view_deviation/view_covered` 僵尸计数。

---

## 六、分波次可落地优化施工路线图（按“观感收益 / 改动成本”排序）

建议拆为 **5 个独立可验收波次** 渐进实施，每波结束后用同一套 Sponza + Zero Day + Emerald Square 机位跑 BRP 读数 + `PrintWindow` 截图 A/B 对比：

### Wave 1：零架构风险的“立竿见影细节飞跃”（预计改动 ~120 行，立刻追回 60%+ 观感落差）
- **核心改动**：
  1. `[P0-1]` `gbuffer_composite.wgsl:166` 恢复 100% 烘焙材质 AO + `0.85~1.0` SSAO 调制；`ibl.wgsl:185` 恢复 `min(occlusion, ssao)`；`ssao.wgsl:148` 收紧掠射淡出至 `0.02..0.12`；
  2. `[P0-2]` `sampling.wgsl` + `estimation.wgsl` 切回**均匀半球采样 + 标准 Ramamoorthi 辐照度 SH 投影**（同步修正 `sampling.wgsl:23` 哈希常数 `0x21F0AAADu`、`compression.wgsl` `128/255` 零点、`lookup_eval` 裁负与 `global_probe`/`patch_alloc` 种子统一）；
  3. `[P0-9]` `compression.wgsl:38-45` 平面距离权重升级为 Unity 高斯平方 `exp(-0.6931472 * d_norm²)`，去 `1cm` 地板改为 `1e-4`；
  4. `[P1-1]` `DENOISE_STEPS` 改为 `[1, 2, 2, 3]`、高斯核收紧 `[1.0, 0.5, 0.25]`、Medium 降为 `2` 遍，`screen_temporal` 收紧 `alpha = 0.25` + `1.5σ`；切断 `estimation.wgsl:154` 回读 `b14`；
  5. `[P1-8]` 修复 `AutoWB` 室内洗灰（加 `outdoor_factor` 门控、移至线性域、不篡改 `ColorScope.enabled`）与双槽曝光单缓冲化 + 切场景复位 `key`。
- **验收标志**：砖缝/石雕凹凸立体感显著增强，墙根与家具接地接触阴影压实不再发飘，红地毯/暖墙色渗不再被洗灰，平行柱/墙边缘不再互相晕染。

### Wave 2：屏幕几何与查表/上采样精度对齐 Unity（彻底消灭轮廓毛刺、曲面折面与 4×4 马赛克）
- **核心改动**：
  1. `[P0-3]` 升级 9-tap 二阶 NDC 线性外推 `FlatNormalResolution`（推荐拆全分辨率 `RGBA8_SNORM` 独立 Pass 供 `patch_alloc` / `screen_guide` / `upsample` 共享，同步消灭 `upsample` 4× 矩阵反投影）；
  2. `[P0-5]` 修复 `patch_alloc.wgsl:234` 级联交界奇偶锁死；
  3. `[P1-2]` `screen_gather.wgsl` 恢复真 `push.samples` 切平面抖动 + `cosSpread = 0.90` 法线锥抖动 + `rank == 0` 过滤（中心 miss 不早退）；
  4. `[P0-10]` 分离内部有效掩码与 `outer_volume_fade`，根治室内 `cov < 1` 漏室外晴空漫反射与高光；
  5. `[P1-2]` + `[P2-3]` `upsample.wgsl` 对齐 `(1,1)`/`(0,0)` 子像素中心、法线权重降为 `nd^1`~`nd^2`、`+0.01*bilinear` 兜底并补 `3×3` `var<workgroup>` LDS 缓存。
- **验收标志**：拱门/圆柱曲面消除 16 桶硬色带与 4×4 锯齿，长走廊掠射墙与门窗边缘零法线贴图噪斑，暗室角落零蓝天闪斑。

### Wave 3：路径追踪、局部光、自发光与 BLAS 正确性闭环（根治死黑块、漏光与局部光失能）
- **核心改动**：
  1. `[P0-7]` 修复 `LodGroups::blas_asset_id` 与 `ObjectRecord` LOD 错读，优先对 LOD 0 建 BLAS 并保证几何表 100% 同源；
  2. `[P0-4]` `patch_alloc.wgsl` 改为每帧经单写者纪元锁刷新已有 Patch 几何 + 2D `RandomPermute` 洗牌，并修复历史种子世界切平面校验与 `update_count = 12`；
  3. `[P0-6]` + `[P1-6]` 修复 `punctual_bounce_sample` 起点/距离自遮挡归零 Bug + 遮挡射线后置 + 多灯分层 + 估计端 `M=4/8` RIS 蓄水池重采样；
  4. `[P1-3]` 补齐 `hit.front_face || double_sided` 无效样本剔除、压回 `ray_offset`（1~10mm）、升级 Gautron `±0.01·v` `voxel_warp_position`、限制 `cache_evaluate` 粗级联回退防室外阳光穿墙；
  5. `[P1-4]` + `[P2-2]` 修正自发光 `pdf_nee` 真实 `d²` 消除 `<0.5m` 能量黑洞、保色削顶、单面剔背与精确重心 UV 采样；命中漫反射 Mip 加 `+2.0` 偏置 + `0.97` 反照率上限 + 二跳太阳几何面门限 + `env_cube` Mip 0。
- **验收标志**：Zero Day 多点光/灯带 `<0.5m` 近场泛光与中远景局部光反弹全部点亮且低噪，Sponza/LOD 场景零死黑格与薄墙穿光。

### Wave 4：收敛速度、动态响应、高档位体素精度与室内外高光一致性
- **核心改动**：
  1. `[P0-8]` + `[P1-5]` 修复 R2 序列受 `effective_stride` 塌缩；Med/High `rotation_stride` 降为 `1`；High/Ultra `QualityPreset` 升级 `res = 48 / 64`（`0.33m / 0.25m`）；恢复 `SCROLL_VOXEL_STEP = 1` 与连续 `resolve_volume_focus`；
  2. `[P0-11]` + `[P0-12]` + `[P1-7]` 废除 `patch_gate_on` 1m 外冻结与 `model_only` 全屏重置；修复 `enclosed_indoor` 误冻结窗外、`GiEnvKey` 补全、`ibl_enabled=0` 保留人工光 SCGI；解开高显著性 `local_change` 自适应收敛并在 `eviction` 收敛判据加入短/长均值一致性；
  3. `[P1-9]` `defrag.wgsl` 改 `workgroup` 前缀和保序零空洞零搬移 + 高水位提速；修 `eviction.wgsl:62` `bounce_alloc` 判据；
  4. `[P1-10]` + `[P2-1]` 逐像素天空可见度替代相机头顶 `outdoor_sky_gate`、`transparent_forward.wgsl` 接入只读 SCGI 查表、漫反射扣 `(1 - f_env)`、SSAO 补半分辨率双边去噪与 `direct_ao_strength`。
- **验收标志**：室内看窗外旋转太阳实时跟手且窗外高光锐利，移动物体阴影与反弹无冻结/沸腾，High/Ultra 精细度肉眼拉开档差，大位移零分配失败。

### Wave 5：工程收口、诊断探针修复与六维注释规范对齐
- **核心改动**：
  1. `[P0-13]` + `[P1-12]` + `[P2-5]` 修复 `Frozen` 态 `gi_census`/`gi_estimate_probe` 不可用；修复调试视图 4/5/7 空洞涂绿、视图 10 `NaN` 吞零并补滤波后辐照度视图；清理 `gi_stats` 死计数并补齐 `scgi_low_probe` L1 物理还原与 `commands.rs` 行为单测；
  2. `[P2-3]` + `[P2-4]` + `[P2-6]` 补齐 `record_clear_counters` `VERTEX|FRAGMENT` WAR 屏障、`bake_plan` 排除 `sun_gain/sun_radius`、`InstanceLedger` 区分自发光移动、偶数 `res` 校验、`bounce_requests` 收口 `1024`；
  3. `[P3-1]` + `[P3-2]` 清理所有死字段/重复 JSON 序列化，逐条订正 15+ 处失真中文注释并更新 `.agents/docs/笔记/SCGI/README.md`。
