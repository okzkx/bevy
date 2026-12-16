# 渲染管线模式与 VisBuffer：像素上的光照信息从哪来

[GPU-Driven 本质](../可见性与GPU驱动/GPU-Driven%20本质.md)讲完的那条链路，解决的是“**谁在什么时候决定画哪些物体**”：CPU 每帧只写相机参数、允许绘制的物体槽号列表和一条 indirect draw（间接绘制，绘制参数放在显存缓冲里让 GPU 自己读）命令，GPU 里的计算着色器算完可见性与 LOD 档位，图形阶段直接消费命令。

但故事只讲了一半——确定要画哪些物体之后，**每个像素的颜色具体在什么时候算、中间数据怎么存**，是另一层完全独立的问题。一个不透明像素要算出最终颜色，得知道它的反照率、法线、粗糙度、金属度、自发光、被哪几盏灯照到、有没有落进阴影里。把这两层拆开看，它们的成本完全跟着不同的变量走：

| 决策层 | 回答什么问题 | 成本主要跟着谁涨 |
|---|---|---|
| 决策与提交层（GPU 驱动渲染，GDR） | 画哪些物体、用哪档模型、绘制命令怎么生成 | 场景里的物体数量 |
| 着色数据组织层（Forward / Deferred / VisBuffer） | 每个像素的材质和光照什么时候算、中间存成什么格式 | 光源数量、材质复杂度与像素带宽 |

也就是说，**“要不要上 GPU 驱动”和“选前向还是延迟渲染”是两个互不影响的选择。** 场景里有一万块石头但只有一盏太阳光，上 GPU 驱动很划算，延迟渲染却未必必要；反过来，室内只有几十件家具却挂了上百盏彩灯，延迟渲染很划算，GPU 驱动反而是多此一举。

在延迟渲染（Deferred）里，几何 pass 先把不透明物体的材质参数写进一组和屏幕一样大的中间图，叫作 **G-buffer（几何/材质缓冲）**，后面的光照 pass 再读这组图逐像素算颜色。而 **VisBuffer（Visibility Buffer，可见性缓冲）**站在同一个中间图位置上，换了一种完全不同的存法：每个像素不存反照率和法线，只记下“它被哪个三角形盖住了、落在三角形的什么位置”，等后面着色时再去原表里把材质算出来。

> **“要不要 GPU 驱动”和“用哪种着色管线”互不影响；而 VisBuffer 不是在 G-buffer 之外再多加一层缓冲，它和 G-buffer 承担的是同一个中间环节（一个存材质结果，一个存三角形编号和重心坐标），通常二选一，不会凭空并存。**

下面先看商用引擎怎么自由搭配这两层，再拆解 VisBuffer 的原理与代价，最后对照 `ash_renderer` 现在的真实架构。

## 一、商用引擎的真实搭配：前向和延迟都在用 GPU 驱动

先解释两个后面会反复提到的词：**几何簇（cluster）**指把一个大网格切成许多小块（每块几十到上百个三角形），方便 GPU 按小块单独剔除和光栅化；**微三角形**指投到屏幕上连一个像素都盖不满的极小三角形。

| 引擎或游戏系列 | 着色管线模式 | GPU 驱动形态 |
|---|---|---|
| UE5 Nanite | Deferred（延迟渲染） | 间接绘制 + 几何簇微三角形 + VisBuffer |
| Frostbite（寒霜引擎，GDC 2016） | Deferred | compute 剔除 → 间接绘制 |
| Ubisoft（育碧，SIGGRAPH 2015） | Deferred Lighting | GPU 剔除发间接绘制 |
| Unity 6 GPU Resident Drawer | URP 下仅支持 Forward+ | 实例常驻显存 + GPU 剔除（需手动开启） |
| DOOM 系列（id Tech） | Clustered Forward（分簇前向） | 预生成网格绘制命令 + GPU 剔除 |
| 使命召唤（COD 系列） | Clustered Forward+ | GPU 剔除 + 间接绘制 |

大世界 3A 游戏确实偏爱延迟渲染（主要是历史积累加上多光源需求），但这绝不是 GPU 驱动的前提——id Tech 和使命召唤证明，分簇前向照样能跑满全套 GPU 剔除和间接绘制；Unity 6 的 GPU Resident Drawer 甚至只支持 URP 的 Forward+ 路径，正好从反面印证了两者互不绑定。

怎么选着色管线模式，主要看四个因素：

- **光源数量**：传统前向渲染（画每个物体时当场把所有灯光算完）在灯多时成本飙升；延迟渲染在全屏光照 pass 里每个像素只算一次，不会乘以物体数。Forward+（分簇前向）先把屏幕切格、筛出每格光源再前向着色，专门补齐了前向的多光源短板。
- **材质复杂度与遮挡重绘**：延迟渲染保证只为最终露出来的可见像素算一次复杂光照；前向渲染如果没做好深度预渲染（Z-prepass），被近处墙盖住的像素可能白算一遍光照。但延迟渲染需要把整套材质写进 G-buffer 再读回来，要另付一笔显存带宽。
- **要不要硬件 MSAA**：前向渲染可以直接开启硬件 MSAA（每个像素存多份样本再平均抗锯齿）；延迟渲染如果开 MSAA，整组 G-buffer 附件都要按样本数倍增，带宽极贵，所以通常改用 SMAA 或 TAA 这类后处理抗锯齿。
- **半透明占比**：半透明必须逐层混合，没法先收集材质再统一着色；场景里半透明越多，延迟渲染能占的便宜就越小。

## 二、真正和 GPU 驱动挂钩的其实只有两件事

看完整张组合表会发现，真正和 GPU 驱动息息相关的，并不是“前向还是延迟”，而是下面这两点：

### 1. 不透明主通道和半透明通道必须分开

不透明物体可以写深度，能放进同一条间接绘制命令缓冲里“一次画完”。但半透明物体每画一层都要读取已有颜色并按透明度叠加上去，顺序绝不能乱，没法塞进不透明那条命令缓冲里。因此几乎所有 GPU 驱动引擎都是混合结构：不透明物体走 GPU 驱动主通道，半透明物体单独走一条独立的前向通道，借不透明留下的深度做测试。

在 `ash_renderer` 里也是这么干的：`build_indirect` 遇到半透明材质时会直接把它的 `instanceCount` 写成 0（不进不透明绘制）；半透明物体另由 `transparent_collect` 收集、`transparent_sort` 排序、`transparent_gather` 组装成第二条间接绘制命令缓冲，最后在透明前向 pass 里一次 `cmd_draw_indexed_indirect` 画完。两条命令缓冲、两个 pass，井水不犯河水。

### 2. 极致的微几何规模，倒逼着色层进化出 VisBuffer

UE5 Nanite、id Tech、寒霜引擎最终都走向了 VisBuffer 或 Deferred Material（几何阶段只写可见性标记，材质推迟到后面解析阶段再算）。这并不是因为“用了 GPU 驱动就必须用 VisBuffer”，而是有一条清晰的因果链：**场景物体和面数涨到一定量级 → 必须上 GPU 驱动并把网格切碎成几何簇 → 画面里塞满覆盖不到一个像素的微三角形 → 光栅化阶段给每个三角形插值整套材质写 G-buffer 的开销彻底爆炸 → 才被迫改用只存编号的 VisBuffer。**

## 三、VisBuffer 的工作原理：每个像素只记“被谁盖住”

VisBuffer 也是一张和屏幕一样大的中间图，但每个像素只记极少的信息：

- 盖住这个像素的**三角形编号**（以及所属的实例或几何簇编号）。
- 这个像素在三角形内部的**重心坐标**（用三个顶点的权重表示像素落在三角形里的精确位置）。

它完全不存反照率、法线、粗糙度这些材质结果。所有属性统统留到下一阶段的 **resolve（解析，全屏逐像素拿着三角形编号去查原始顶点和材质表、现场插值算出属性）** 才算。

| 对比维度 | G-buffer（传统延迟渲染） | VisBuffer（可见性缓冲） |
|---|---|---|
| 每像素存什么 | 反照率、法线、粗糙度、金属度、AO、自发光等 | 三角形编号（+ 实例/簇号）+ 重心坐标 |
| 常见每像素字节数 | 通常 30～40+ 字节；本仓库现行 28 字节（含深度） | 常见约 8 字节（32 位编号 + 两个 16 位重心坐标） |
| 材质属性什么时候算 | 光栅化时就算好，按附件格式压缩写死 | resolve 阶段回查顶点和索引缓冲现场插值 |
| 法线与 UV 精度 | 受 G-buffer 附件格式量化损失 | 直接从原始浮点顶点重算，不经过附件量化 |

走完一帧需要四步：

1. **光栅化只写编号**：画全部不透明几何，深度测试照常，但片元着色器只往 VisBuffer 里写“最前面那个三角形的编号 + 重心坐标”。
2. **全屏 resolve 解析**：逐像素读出三角形编号，去常驻显存里的索引缓冲和顶点缓冲把三个顶点抓出来，按重心坐标现场插值出法线、UV、切线；再拿材质编号去 bindless 贴图表里采样纹理、凑出材质参数。
3. **计算光照**：拿着刚凑齐的材质信息算光照。
4. **输出颜色**。

VisBuffer 之所以能和极致 GPU 驱动一拍即合，背后有三条环环相扣的理由：

1. **躲开微三角形的属性插值爆炸**：Nanite 一帧要消化数以亿计的微三角形，很多三角形在屏幕上甚至占不满一个像素。如果在光栅化阶段就给每个三角形插值整套属性再写进 G-buffer，绝大部分计算都会被更近的三角形盖掉白费。VisBuffer 把材质计算推迟到“尘埃落定、确定这个像素最终归谁”之后，每个屏幕像素只算一次。
2. **和 bindless 查表是一脉相承的思路**：本仓库在 5.1 段把 CPU 逐物体推 96 字节参数，换成了让 GPU 拿着一个 4 字节槽号去读常驻表（5.3 段起槽号直接放进间接命令的 `firstInstance`）；VisBuffer 相当于把同一招延伸到了像素级——像素不背着一整包材质跑，只记一个三角形编号，用的时候再去表里查。本仓库的对象表（48 字节/行）、材质表（80 字节/行）和 bindless 贴图表其实已经把“查表底座”搭好了，缺的只是几何侧按几何簇和三角形编号提交、光栅化的路径。
3. **把全屏读写带宽打下来一个量级**：拿一张传统的 40 B/px G-buffer 算账：在 4K 分辨率（3840×2160，约 830 万像素）下，写一遍就是约 332 MB，光照再读一遍又是 332 MB；跑 60 帧就是约 **40 GB/s** 的显存流量（忽略硬件压缩的理论上限）。换成 8 B/px 的 VisBuffer，一写一读每帧只要约 133 MB，60 帧约 **8 GB/s**，直接省出一个数量级。早在 Nanite 之前，id Tech 和寒霜引擎采用 VisBuffer 的核心动力正是为了省带宽。

## 四、G-buffer 和 VisBuffer 站在同一个位置上，有三种常见接法

在整条管线里，几何阶段和光照阶段之间有一个固定接口位：放每像素的中间结果。G-buffer 和 VisBuffer 干的是同一份活，业界衍生出了三种主流形状：

```text
1. 传统延迟渲染（ash_renderer 现行方案）：
   光栅化直接算材质 → 写 G-buffer → 光照 pass 读 G-buffer 算光 → 输出颜色

2. UE5 Nanite（延迟管线里的链式融合）：
   光栅化只写三角形编号 → resolve 回表算材质 → 写进 G-buffer → 原有光照 pass 照旧 → 输出颜色
   （相当于用 VisBuffer + resolve 替掉了原本的几何写入，后面一整套光照后处理不动）

3. 纯 VisBuffer（id Tech / 寒霜部分方案）：
   光栅化只写三角形编号 → resolve 回表算材质 → 当场直接算光照 → 输出颜色（没有 G-buffer）
```

UE5 把 resolve 的结果再写回 G-buffer，是为了兼容引擎里积累了十几年的庞大延迟光照和后处理系统，属于工程妥协，不要误以为“VisBuffer 必须生成 G-buffer”。纯 VisBuffer 引擎解析完材质就直接算完光照，压根不落 G-buffer。

这两种中间格式什么时候该选谁，判据非常清晰：

- **选 G-buffer**：画面里的三角形大多覆盖好几个像素，光栅化顺手插值属性很便宜，而且显存带宽扛得住 20～40 B/px。像 Sponza 这类经典建筑场景就是典型——硬换 VisBuffer 不仅省不下多少东西，还多付了一趟全屏 resolve 和大量显存随机读取，往往反而变慢。
- **选 VisBuffer**：画面堆满了覆盖不到一像素的微三角形（光栅化插值算力吃不消），或者高分辨率下 G-buffer 带宽成了硬瓶颈。这时才值得用 VisBuffer 替换掉原本的 G-buffer 几何写入（或者直接走向纯 VisBuffer）。

## 五、换用 VisBuffer 要付出的几笔新代价

天下没有白吃的午餐，VisBuffer 省下带宽和属性插值，同时也会带来四项新成本：

- **全屏 resolve 和随机显存读取**：解析阶段要多跑一趟全屏 pass，每个像素拿着三角形编号去索引缓冲和顶点缓冲里跳着读数据。三角形越碎、相邻像素归属的三角形越不连续，缓存命中率越低，随机读的开销要实打实算进去。
- **依然接不了半透明**：半透明要画一层混一层，既写不进 G-buffer 也写不进只存编号的 VisBuffer——任何“先收集、后统一着色”的方案都躲不开把半透明单拎出来走前向 pass。
- **硬件 MSAA 和运动向量要另想办法**：VisBuffer 同样不原生适合硬件 MSAA，所以 Nanite 配的是 TAA；要做时域抗锯齿或运动模糊时，运动向量也要另写一张附件（Nanite 会额外输出深度和运动向量）。
- **省不了光栅化覆盖测试本身**：VisBuffer 省的是“属性插值”和“G-buffer 带宽”，并不会减少要处理的三角形数量。如果送进来的三角形本身没做好剔除和几何簇合并，光栅化前端一样会卡死。

## 六、`ash_renderer` 现在的真实形态与后续演进

对照前面三种形状，`ash_renderer` 目前稳稳落在**第一种（传统延迟渲染 + 分簇前向透明层）**，没有 VisBuffer。

### 1. 不透明物体：4 张颜色附件 + 深度，共 28 字节/像素

在 `ash_renderer/src/render/passes/gbuffer/resources/gbuffer_targets.rs` 里，G-buffer 的现行布局如下：

| 附件 | 格式 | 每像素 | 存放内容 |
|---|---|---|---|
| `albedo` | `R8G8B8A8_UNORM` | 4 B | 线性反照率（贴图采样时硬件解码 sRGB 再乘材质基色） |
| `normal` | `R16G16B16A16_SFLOAT` | 8 B | 世界空间法线 xyz |
| `matparam` | `R8G8B8A8_UNORM` | 4 B | `metallic` / `AO` / `perceptualRoughness` / `reflectance` |
| `emissive` | `R16G16B16A16_SFLOAT` | 8 B | 线性自发光 rgb（可大于 1，直接叠加进 HDR） |
| `depth` | `D32_SFLOAT` | 4 B | reverse-Z 深度（近处值大、远处值小，背景为 0） |
| **合计** | | **28 B** | 不含合成输出的 HDR 目标；槽 2 预留 `motion vectors` 不分配 |

`ash_renderer/shaders/scene/gbuffer/gbuffer_write.wgsl` 在光栅化阶段直接采样贴图、用屏幕空间导数现场算 TBN（切线空间基）、处理 MASK 镂空裁切，然后一口气写进这 4 张颜色附件和深度图。没有三角形编号表，也没有 resolve pass。

### 2. 延迟光照合成：`gbuffer_composite` 汇总直接光与间接光

`ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl` 是全屏光照合成 pass：读取 4 张 G-buffer 颜色附件和深度图（反投影重建世界坐标），再结合 3D 光源分簇列表、独立屏幕阴影遮罩（Shadow v2）、IBL 环境光照、SCGI v2 表面缓存全局光照与 SSAO 遮蔽，用 Filament BRDF（基于物理的表面反射模型）算完直接光和间接光，最后叠加上自发光，输出到 HDR 目标（`R16G16B16A16_SFLOAT`）。背景由深度为 0 判定，画出程序化天空。合成之后还会按需跑一趟 SSR 屏幕空间反射叠加回 HDR。

### 3. 透明物体：Clustered Forward 独立命令链

透明层排在合成和 SSR 之后，在已经画好不透明场景的同一张 HDR 目标上做混合：

- `ash_renderer/shaders/scene/transparent/transparent_forward.wgsl` 复用同一套方向光（带轻量 4-tap 硬件 PCF 阴影）、3D 分簇点光源、IBL 环境光和 Filament BRDF；深度附件直接重绑 G-buffer 留下的深度图，只测不写。
- 光源分簇在 `ash_renderer/src/render/passes/lighting/config/cluster_grid.rs` 和 `ash_renderer/src/render/passes/lighting/passes/cluster_build.rs` 实现：屏幕按 32×32 像素切格，深度按近密远疏的指数方式切 32 片（0.1 m 到 200 m），每格最多记 16 盏灯，一份列表同时供不透明合成和透明前向读取。
- 透明行由 `transparent_collect` 收集、`transparent_sort`（容量 16384 的 GPU 双调排序，由远到近）排序、`transparent_gather` 组装 20 字节/条的间接命令，最后一次 `cmd_draw_indexed_indirect` 画完；如果当前帧一个透明物体都没有，整条透明计算和绘制通道直接跳过。

### 4. 和步骤 5 的提交链完美解耦：只换着色层，不动提交层

早在步骤 5 搭好 GPU 驱动的视锥剔除、遮挡、LOD 和间接绘制闭环时，着色层还是最简单的单 pass 前向渲染。后来步骤 8 到步骤 12 把着色层彻底换成了“4 附件 G-buffer + Shadow v2 + SCGI v2 + SSAO + 合成 + SSR + 透明前向”，主视图不透明物体的提交方式却**几乎一字未改**：G-buffer pass 依然只发一次 `cmd_draw_indexed_indirect`，依然按 `firstInstance` 去查对象表、模型环和材质环，依然零逐物体 push constant。这就是开头说的“决策提交层和着色数据组织层互不影响”最真实的工程证明。

### 5. 未来升级路线：还剩 VisBuffer 这一步没走

在 [外置拓展需求条目 5](../../开发步骤/外置拓展需求/外置拓展需求.md) 里，早期登记过两条着色升级路：光源变多走 Forward+，微几何或带宽吃紧走 VisBuffer。其中多光源问题已经被步骤 8 的 3D 分簇光源列表彻底解决（不透明延迟合成和透明分簇前向共用同一份列表），如今只剩 VisBuffer 这一档还留着没做。

如果将来真的上了海量微三角形、决定走 VisBuffer，它在本仓库最自然的接法会是 UE5 式的上游替换：保留现有的光照合成、阴影和后处理链，把 `gbuffer_write` 换成“只写三角形编号 + 重心坐标”的轻量光栅 pass，再补一趟全屏 resolve 生成 G-buffer（或者直接进光照）。常驻对象表、材质表和 bindless 贴图表全都是现成的，真正需要新建的是几何簇切分、按簇提交和三角形编号查表这套几何底座。

## 自测

1. 一个场景里物体非常多但只有一盏太阳光，该不该上 GPU 驱动？该不该上延迟渲染？为什么两个答案可以不一样？
2. 为什么半透明物体既写不进 G-buffer，也写不进 VisBuffer？`ash_renderer` 的透明层怎么处理深度、光照和排序？
3. VisBuffer 里每个像素存哪两样东西？resolve 阶段拿它们具体干什么？
4. 什么场景下 VisBuffer 比 G-buffer 更划算？在 `ash_renderer` 目前的 Sponza / Emerald 这类常规面数场景里硬上 VisBuffer，会多付哪些代价？

## 相关阅读

- [GPU-Driven 本质](../可见性与GPU驱动/GPU-Driven%20本质.md)：讲清决策与提交层的完整闭环，本篇紧接其后讲着色数据怎么组织。
- [为什么没有全上 GPU 驱动](../可见性与GPU驱动/为什么没有全上%20GPU%20驱动.md)：讲 GPU 驱动的适用边界，以及半透明与特殊物体的分层处理。
- [延迟渲染管线一帧全景](延迟渲染管线一帧全景.md)：完整走一遍本仓库一帧内从计算、阴影、G-buffer、SCGI/SSAO、合成/SSR、透明到后处理的全流程。
- [8.1 功能流程导读](../../开发步骤/8-完整延迟渲染管线/8.1-G-buffer与不透明几何/8.1-功能流程导读：G-buffer与透明层的帧流走读.md)：G-buffer 与透明层最初落地时的逐时刻走读。
- [外置拓展需求条目 5](../../开发步骤/外置拓展需求/外置拓展需求.md)：着色管线模式升级的历史登记（阅读时注意其正文停留在步骤 8 改延迟渲染之前）。

## 来源

- 上游知识库：《GPU-Driven Rendering》《延迟渲染》（`C:\Users\zengkaixiang\.agents\docs\游戏制作\游戏引擎\渲染\渲染管线\`）。
- 行业公开资料口径（非本仓库实测）：
  - UE5 Nanite：VisBuffer + Material Resolve + Deferred Lighting 链式融合。
  - Frostbite，GDC 2016 *Optimizing the Graphics Pipeline with Compute* 与 Deferred Material 公开分享。
  - Ubisoft，SIGGRAPH 2015 *GPU-Driven Rendering Pipelines*。
  - Unity 6 GPU Resident Drawer 官方文档（URP 仅 Forward+ 支持，手动开启，只接管 Mesh Renderer）。
  - id Tech（DOOM 系列）与 COD 系列：Clustered Forward+ 搭配 GPU 剔除与间接绘制。
- 本仓库代码：
  - `ash_renderer/src/render/passes/gbuffer/resources/gbuffer_targets.rs`（4 颜色附件 + 深度，28 B/px，槽 2 预留 motion vectors）
  - `ash_renderer/shaders/scene/gbuffer/gbuffer_write.wgsl`、`ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`
  - `ash_renderer/src/render/passes/lighting/passes/composite_pipeline.rs`、`ash_renderer/src/render/passes/lighting/config/cluster_grid.rs`、`ash_renderer/src/render/passes/lighting/passes/cluster_build.rs`
  - `ash_renderer/src/render/passes/transparent/passes/transparent_passes.rs`、`ash_renderer/src/render/passes/transparent/passes/transparent_pipeline.rs`、`ash_renderer/shaders/scene/transparent/transparent_forward.wgsl`
  - `ash_renderer/src/render/frame/record_frame.rs`
  - `ash_renderer/src/render/resident/tables/instance_table.rs`、`ash_renderer/src/render/resident/tables/instance_records.rs`（对象表 48 B、材质表 80 B、模型环 64 B、间接命令 20 B）
