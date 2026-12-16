# Unity SCGI 调研：Surface Cache GI 与世界空间辐射缓存

想要在全动态场景里做实时全局光照（让光线在墙面和地面之间多次反弹），传统做法有两难：静态烘焙（lightmap）在物体移动或昼夜变光时全部失效，而让屏幕上每个像素都发射光线追踪又太吃显卡算力。Unity 推出的 SCGI（Surface Cache Global Illumination，表面缓存全局光照）走的是第三条路——把光线预算花在世界空间的缓存条目上，而不是花在每个屏幕像素上。读完这篇，你可以看懂 SCGI 的核心设计、它从哪三个行业方案吸收了灵感，以及为什么“按空间格子缓存表面光照”正在成为新一代动态全局光照的主流。

**SCGI 的核心思路只有一句话：射线只负责更新世界空间缓存里的表面条目（patch），屏幕像素不直接发射线，只去缓存里查结果；它只管漫反射间接光，镜面反射交给反射探针和屏幕空间反射。**

## SCGI 是什么，它想解决哪三个难题

先纠正一个常见误会：SCGI 里的 SC 指的是 **Surface Cache**（表面缓存），不是 Screen-space（屏幕空间），也不是什么着色器配置缩写。这是 Unity 光照团队公开预览的新一代动态漫反射全局光照方案，目标随 Unity 6.7 LTS 发布，并由 URP（通用渲染管线）率先落地（背景与官方定位见 [Surface Cache GI Preview - Unity Discussions](https://discussions.unity.com/t/surface-cache-gi-preview/1720494)）。

它明确定位为**只做漫反射（diffuse-only）的动态全局光照**，用来解决传统烘焙方案搞不定的三件事：

1. **动态几何**：可破坏场景、程序化生成的地图、城建摆放的建筑、开关门以及流式加载的大世界，间接光可以随着几何体变化实时更新。
2. **动态光照**：昼夜循环、开关室内灯、手电筒和火把。过去 Enlighten 和 APV（自适应探针体）的情景切换虽然能改光，但都需要提前预计算，而且场景几何必须静止；SCGI 把这两道限制都拆掉了。
3. **开发期免烘焙**：美术和关卡设计师调灯、挪墙时不用干等烘焙。Unity 官方甚至直白地建议：开发阶段用 SCGI 换取极快的迭代速度，如果游戏发布时场景以静态为主，依然可以切回烘焙换取最高性能。

SCGI 的设计优先级很能体现大众引擎的务实态度：**平台覆盖范围、运行帧率、易用性和稳定性，排在极限画质前面**。它没有强绑高端显卡的硬件光追，官方目前只做 URP（HDRP 暂未排期）；硬件光追只在 DX12、PS5 和 Xbox Series 上启用，Metal 和 Vulkan 上则自动回退到计算着色器（compute shader）软件求交。

## 运行起来大概长什么样

结合 Unity 6.7 Beta 官方手册和公开源码，SCGI 的整套运行方式可以拆成八个清晰环节（源码里的缓冲区布局、公式和调度顺序见同目录的 [Unity SCGI 实现](Unity%20SCGI%20实现.md)）：

- **覆盖范围由体积组件决定**：用 `Surface Cache Volume` 定义一片跟随相机的立方体覆盖区，主要参数是世界边长 `Size`、单边格数 `Resolution` 和级联层数 `CascadeCount`。想要罩住更大的范围，应该增加级联层数（近处格子细、远处格子粗），不要盲目拉高分辨率，否则三维格子总数会按立方暴涨。
- **级联格子加定长 patch 池**：世界空间按级联切成三维格子，每个格子再按表面朝向分成 16 个方向桶，每个桶最多对应一条 patch（表面光照缓存条目）。所有 patch 住在一个容量固定为 65,536 条的环形缓冲里；池子满了就不再新分配，保证显存和算力有明确上限，不会越跑越炸。
- **射线只从 patch 发射**：每条 patch 每帧只打极少量光线（默认 2 个样本，四档画质分别是 1、2、4、8），新生成的 patch 会乘上预热倍率加快收敛。光线打到其他表面时，直接从缓存里读对方存好的光照，于是多次反弹就自然通过“缓存查缓存”摊平到了每一帧里。
- **为什么 DLSS/FSR 这类重建器帮不上忙**：因为射线预算按 patch 摊派，不是按屏幕像素每帧发一根射线，所以噪声长在世界空间的 patch 粒度上，不符合“每像素一个随机样本”的屏幕降噪假设，必须依靠 SCGI 自己的世界空间滤波和时域累计来稳住画面。
- **屏幕端只做低分辨率查询和滤波**：屏幕只在 1/4 分辨率上去世界缓存里查光照，做几遍保边去噪后双边上采样回全分辨率，写出一张辐照度纹理给不透明物体直接读取。透明物体不进缓存，着色时退回环境探针。
- **超出覆盖范围用全局探针兜底**：开启 `DistanceFallback` 后，距离相机太远、落在体积之外的像素会读取一张由环境立方体贴图算出来的 16 方向全局探针。它不发射线也没有遮挡感，官方建议搭配 SSAO（屏幕空间环境光遮蔽）补出接触暗角。
- **依赖运动矢量（Motion Vectors）加速新表面收敛**：屏幕新露出表面、刚分配出 patch 时，会用运动矢量把上一帧对应位置的屏幕光照重投影过来当初始值。早期预览版在编辑器 Scene 视图里容易出瑕疵，正是因为那时 Scene 视图没有运动矢量。
- **底层统一走 `UnifiedRayTracing` 抽象层**：显卡支持内联硬件光追（inline ray tracing，也就是在普通着色器里直接查射线求交）就走硬件，不支持就切到计算着色器跑软件 BVH（层次包围盒）求交。

在可调参数上，官方提供了 Low、Medium、High、Ultra 四档预设，打包了体积分辨率、每帧样本数、预热倍率、时域平滑、空间滤波、屏幕查找样本数、去噪遍数以及碎片整理（defrag）次数。默认的 Medium 档是 128 米覆盖、4 级级联、32 分辨率，最细一级格子约 0.5 米，正好落在官方推荐的 0.25～0.5 米区间。

早期预览帖列出的不少缺陷在后续版本已经陆续修补：例如地面或墙面正好与坐标轴平齐导致的闪烁，通过量化前加微小准周期偏移缓解；自发光三角形有了专门的列表和多重重要性采样（MIS，把按面积采样和按半球采样加权合并以降低噪声）；XR 双眼和双面全局光照也已进入 6.7 Beta。到 6.7 为止仍有限制的主要是：镂空贴图（alpha cutout，6.7 里按实心三角形算，7.0 alpha 才补上支持）、蒙皮动画与程序化网格的加速结构更新（暂建议排除或用简化代理体），以及反射探针无法直接捕获 SCGI 的间接光。

## 发布状态、源码位置与使用许可

截至 2026 年 11 月调研时，SCGI 尚未随正式版发布，但文档和源码已经可以完整看到：

- **版本进度**：6.7 处于 Beta 阶段（6000.7.0b9，已功能冻结），目标作为 6.7 LTS 发布；URP 包版本号为 17.7.0，更新日志已写明 Surface Cache GI 公开发布。Unity 7 Alpha（7000.0.0a16）则走得更靠前，多了 alpha cutout、实体剔除（Entity Culling）和材质分辨率控制等特性（更早的 a9 版本尚无这些功能）。
- **官方手册**：6000.7 预发布文档已成体系，包括[总览](https://docs.unity3d.com/6000.7/Documentation/Manual/urp/surface-cache-gi.html)、[启用步骤](https://docs.unity3d.com/6000.7/Documentation/Manual/urp/surface-cache-gi-set-up.html)、[质量与性能调优](https://docs.unity3d.com/6000.7/Documentation/Manual/urp/surface-cache-gi-tune.html)、[自定义 Shader](https://docs.unity3d.com/6000.7/Documentation/Manual/urp/surface-cache-gi-custom-shader.html)、[排障指南](https://docs.unity3d.com/6000.7/Documentation/Manual/urp/surface-cache-gi-troubleshoot.html)与[Volume 参数参考](https://docs.unity3d.com/6000.7/Documentation/Manual/urp/surface-cache-gi-volume-override-reference.html)。
- **源码获取**：可以直接看 GitHub 上 `Unity-Technologies/Graphics` 仓库的 `6000.7/staging` 或 `master` 分支（路径在核心包的 `Runtime/Lighting/SurfaceCache/` 和 URP 的 `Runtime/RendererFeatures/SurfaceCacheGIRendererFeature/`），或者直接翻阅本机安装的 6000.7 Beta / 7.0 Alpha 内置包目录。
- **许可边界**：这些源码受 **Unity Companion License** 约束——阅读、学习原理和对照测试都没问题，但如果把代码整段复制进自己的项目并对外分发会有版权风险。本机学习研究阶段可以对照参考，公开分发前必须替换为完全自研的实现。

## 它的三大灵感来源与共同范式

Unity 官方明确提到，SCGI 吸收了三个代表性系统的思路，但并不是照搬其中任何一家，而是重新组合了一套工程方案。

### Frostbite GIBS：贴在表面上的小圆盘（surfel）

EA SEED 在 SIGGRAPH 2021 发表的 [GIBS: Global Illumination Based on Surfels](https://www.ea.com/seed/news/siggraph21-global-illumination-surfels)，核心做法是把场景表面铺满许多带半径的小圆盘，叫做 **surfel**（表面元素）。渲染器根据屏幕 G-buffer（几何阶段写出的位置、法线等屏幕贴图）的覆盖情况和射线命中点，按需投放这些小圆盘；每个圆盘自己存一份光照并随时间更新，查询时找周围几个最近的圆盘加权混合。

因为只贴着表面放圆盘，不在空气里浪费空间，GIBS 天然避开了体素网格那种严重漏光；但代价也不轻——表面一旦移动或靠近相机，渲染器必须维护一套复杂的空间搜索结构，还要不断处理圆盘的创建、合并、分裂和回收。

### Kajiya Irradiance Cache：跟着射线生长的稀疏级联

Embark Studios 的实验路径追踪渲染器 Kajiya（见 [Kajiya GI overview](https://github.com/EmbarkStudios/kajiya/blob/main/docs/gi-overview.md)）把机制讲得非常透彻。它用一套低分辨率的世界空间辐照度缓存，专门帮二次及以后的弹射光线提前查到后续反弹光（因为只算一次弹射太暗，算完整多弹射又太贵）：

- **数据结构**：12 级跟随相机的稀疏级联网格（clipmap，近处细、远处粗，每级 32×32×32 个体素），指向一个预分配 65,536 条目的数据池；每条存一份 L1 球谐（用 4 个系数描述各方向柔和光照的紧凑格式）。
- **按实际用途投放射线**：屏幕像素不直接查这个缓存，而是先打一次反弹射线，由命中点去查。每个查询点都变成所在格子的投票候选，每帧每格等概率抽一个候选点当射线发射起点。这样缓存自动只长在光线真正在意的地方——比如相机在屋里，候选点都在屋内，从源头减少了室外光漏进屋内的情况。
- **用分级（Rank）挡住反向漏光**：由于缓存会自己查自己，多级弹射可能把屋外的条目传回屋内。Kajiya 给每个条目记录最低弹射层级：屏幕首弹看到的记为 rank 1，由 rank 1 衍生出来的记为 rank 2，以此类推；新投票只有层级不超过旧值才生效，从而阻断跨墙污染。
- **条目内采样与成本**：每个条目里放了一个 4×4 八面体分层的 ReSTIR 蓄水池（记录和复用历史好样本的容器），每帧挑 4 个方向发新样本加 4 条验证射线。在 RX 6800 XT 上 1080p 只要约 `0.55 ms`，但 Kajiya 文档也坦承它存在时域不够稳、缺少空间平滑的缺点。

Unity SCGI 在整体骨架上最接近 Kajiya：同样是跟随相机的级联格子、同样存 L1 球谐、同样用 rank 防止漏光。不同点在于，Unity 用规则三维网格加 16 个方向桶代替单纯体素偏移，用定长环形缓冲和 240 帧心跳超时代替投票和几帧即删。

### NVIDIA SHaRC：世界空间哈希网格缓存

NVIDIA 随 RTXGI SDK 开源的 [SHaRC（Spatially Hashed Radiance Cache）](https://github.com/NVIDIA-RTX/SHARC) 是最偏工程中间件形态的方案。它不用固定大小的数组铺网格，而是把世界空间坐标映射到一张哈希表（hash grid），并用对数分级控制近处细、远处粗，基线开到 $2^{22}$ 条目，冲突或过期后自动驱逐。

SHaRC 整个流程只有三步：

1. **Update（更新）**：只挑屏幕上一小撮像素（比如每 5×5 块挑 1 个，占约 4%，跨帧轮流覆盖全屏）跑路径追踪，把每一段弹射结果写进缓存。
2. **Resolve（归并）**：用计算着色器扫一遍哈希表，把本帧新结果和历史值混合，同时踢掉太久没用的旧条目。
3. **Query（查询）**：正式渲染发射光线时，只要命中点离起点足够远（路径段比当前格子尺寸长，保证缓存精度够用），就直接查缓存提前结束追踪。

此外，SHaRC 还提供了针对手电筒这类突变光源的快速响应模式，以及面向粗糙镜面反射的圆锥展宽判断（只有反射波瓣比体素更宽时才敢查缓存）。

### 四套方案背后的共同规律

把 GIBS、Kajiya、SHaRC 和 Unity SCGI 摆在一起，它们其实共享同一套底层方法论：

1. **把稀缺射线从像素搬到世界缓存**：不再浪费算力让每个像素每帧从头追踪，光线只用来喂养世界空间的缓存。
2. **缓存按需生长**：不管底层是圆盘、级联格子还是哈希表，都只在画面或射线真正用到的区域分配条目。
3. **靠“缓存查缓存”摊平多次反弹**：更新缓存时打出的射线只要命中其他表面，就去读对方现成的缓存，于是无限次反弹变成了跨帧迭代。
4. **时域累计搭配淘汰机制**：一边靠跨帧平均把极少样本的噪点抹平，一边靠心跳超时或验证射线及时淘汰过时数据，让场景变化能跟得上。

## 表面元素池与空间网格缓存：两条不同的组织路线

光看“Surface Cache”这个名字，很容易把 Unity SCGI 的 patch 和 Frostbite GIBS 的 surfel 当成一回事。拆开源码就会发现，它们缓存的**内容**都是表面点的光照，但离散的**对象**完全不同。

**表面元素池离散的是“表面”本身。** GIBS 直接在物体表面铺带半径的小圆盘，圆盘绑定在几何体上，物体一动圆盘就跟着走、互相合并或分裂。查询时要在世界空间里搜索附近的圆盘做加权平均。这样做能保留比格子更细的几何细节，但内存会随场景表面积增长，而且增删合并和邻域搜索写起来非常复杂。

**空间网格缓存离散的是“空间”。** 世界被切成规整的格子，每个格子再按法线朝向分桶，每个桶最多存一条缓存条目。条目里记录一个代表表面点的位置、法线和光照，但它的身份由“格子编号 + 方向桶编号”唯一决定。查询时只要拿坐标算一下就能 $O(1)$ 直接拿到条目，显存在确定格数后也是写死的。代价是单个格子内部更细的明暗变化会丢失，同一个格子同朝向里的多个小面只能共用一条缓存。

Unity SCGI、Kajiya 和 SHaRC 都属于空间网格缓存这一派，区别只在网格形状和回收方式：

| 对比维度 | 表面元素池（如 GIBS） | 空间网格缓存（如 Kajiya / SHaRC / Unity SCGI） |
|---|---|---|
| 离散的对象 | 物体表面上的小圆盘 | 世界空间格子（可带方向桶） |
| 条目身份 | surfel 自身 ID | 格子编号 + 方向桶编号 |
| 查询方式 | 找附近圆盘，需要空间加速结构 | 坐标直接算地址，一步取到（$O(1)$） |
| 显存占用 | 随表面面积和细节多少浮动 | 由格子总数与池容量写死，可控 |
| 格子尺度下的细节 | 能够保留 | 容易丢失 |
| 物体移动怎么处理 | 圆盘跟随移动、合并、分裂 | 条目不动，每帧刷新里面的代表点 |
| 生命周期管理 | 随表面可见性动态增删 | 心跳计时超时驱逐 |
| 主要风险 | 邻域搜索开销大、合并分裂逻辑复杂 | 量化误差、同格多面竞争、轴对齐闪烁 |

理解了“表面是内容、空间格子是地址”，就能立刻明白为什么 Unity SCGI 里一条 patch 的世界坐标会每帧微调：因为它的真实身份是那个空间格子的方向桶，里面的坐标只是本帧挑出来的代表点。

## 对 ash_renderer 的选型启发

对于像 `ash_renderer` 这样的自研渲染器，从 SCGI 和它的三位前辈里最值得带走六条务实经验：

- **从空间网格缓存起步最稳妥**：相比要写空间邻域搜索和合并分裂的表面圆盘，用“级联格子 + 定长 patch 池 + L1 球谐（每条仅 12 个 float）”可以做到固定预算、一步查表、天然适合 GPU 计算着色器并行。
- **真正的硬门槛是光线求交基建**：有了求交能力，缓存更新就是一个普通计算通道。本机 RTX 2060 已经通过 `vulkaninfo` 确认支持 `VK_KHR_ray_query` 和 `VK_KHR_acceleration_structure`，走硬件内联光追比手写整套软件 BVH 省事得多；只有在需要兼容无光追硬件时，才值得参考 Unity Compute 后端的软件求交路线。
- **大胆借鉴官方的功能裁剪**：先专注把漫反射间接光做稳，反射交给 SSR 和环境探针，覆盖范围外用全局探针兜底，不贪大求全。
- **把 `rank` 和 `heartbeat` 当成标准配件**：用 `rank` 隔开“相机直接看到的表面”和“射线间接打到的表面”，屏幕查询只读前者，能挡住最棘手的漏光；用 16 位帧号做心跳超时回收，比维护引用计数轻量得多。
- **提早规划缓存自己的去噪链**：既然屏幕级超分/抗锯齿救不了世界缓存的块状噪声，就必须同步安排 patch 级的时域方差混合、切平面空间滤波以及屏幕端的保边去噪。
- **提前给显存算账**：16 个方向桶虽然能很好地隔离薄墙两面，却也会让索引表膨胀 16 倍（64 分辨率、4 级级联时仅两张索引表就要占掉 128 MB）。在 6 GB 显存的 RTX 2060 上，从 32 分辨率、4 级级联起步最安全。

目前 `ash_renderer` 已经顺着这套选型，在 `ash_renderer/src/render/passes/gi/` 与 `ash_renderer/shaders/scene/gi/` 下基于硬件 `VK_KHR_ray_query` 落地了完整的表面缓存全局光照管线。

## 来源清单

- [Surface Cache GI Preview - Unity Discussions](https://discussions.unity.com/t/surface-cache-gi-preview/1720494)（官方预览帖与开发团队答疑）
- [Unity 6.7 手册：Surface Cache Global Illumination in URP](https://docs.unity3d.com/6000.7/Documentation/Manual/urp/surface-cache-gi.html) 及其子页面（启用步骤、调优、自定义 Shader、排障与 Volume 参数参考）
- [Unity-Technologies/Graphics：core SurfaceCache 源码](https://github.com/Unity-Technologies/Graphics/tree/6000.7/staging/Packages/com.unity.render-pipelines.core/Runtime/Lighting/SurfaceCache)
- [Unity-Technologies/Graphics：URP SurfaceCacheGI 源码](https://github.com/Unity-Technologies/Graphics/tree/6000.7/staging/Packages/com.unity.render-pipelines.universal/Runtime/RendererFeatures/SurfaceCacheGIRendererFeature)
- [GIBS: Global Illumination Based on Surfels - EA SEED](https://www.ea.com/seed/news/siggraph21-global-illumination-surfels)
- [kajiya GI overview - EmbarkStudios](https://github.com/EmbarkStudios/kajiya/blob/main/docs/gi-overview.md)
- [NVIDIA SHaRC - GitHub](https://github.com/NVIDIA-RTX/SHARC)（含集成指南）
- 本机实测与源码对照：Unity `7000.0.0a9` 内置包、`F:\okzkx\TestUnity7`、`vulkaninfo`（RTX 2060 光追扩展核实）
