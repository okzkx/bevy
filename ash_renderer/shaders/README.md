# 着色器目录说明

本目录存放 `ash_renderer` 的全部 WGSL 着色器源码。目录结构与 `src/render/passes/` 中的渲染阶段一一对应，方便查代码和热重载定位。

## 目录分组

### 1. 公共片段库（`common/`，不可直接编译为管线，供入口按需 `// #import <分类/文件名>` 引入）

| 子目录 | 作用 | 包含片段 |
| --- | --- | --- |
| `common/core/` | 全管线基础数据结构、通用数学与几何工具 | `frame`、`math`、`instance`、`mesh`、`lod_pick`、`fullscreen`、`octahedral` |
| `common/lighting/` | 光照、材质、阴影、反射、环境光与天空公式 | `brdf`、`cluster`、`cluster_lighting`、`ibl`、`shadow`、`shadow_ubo`、`sky`、`ssr` |
| `common/gi/` | 表面缓存全局光照（SCGI）的体素格子、采样、编码与调试色板 | `cell`、`debug`、`lookup`、`sampling`、`compression`、`ring`、`bounce`、`light_sample`、`emissive` |
| `common/ray_tracing/` | 硬件光线追踪命中插值与透明裁剪辅助 | `raytracing`、`raytracing_alpha` |
| `common/post/` | 色彩空间、色调映射、调色与 SMAA 公共函数 | `color_space`、`tonemap_shared`、`color_grading`、`smaa_common` |

### 2. 入口着色器（共 66 个，文件名去掉 `.wgsl` 即全局唯一标识）

| 目录 | 对应 Rust 阶段 | 负责的工作 |
| --- | --- | --- |
| `visibility/`（5） | `passes/visibility` | GPU 视锥剔除、Hi-Z 深度金字塔、遮挡剔除、LOD 选择与间接绘制命令打包 |
| `scene/gbuffer/`（1） | `passes/gbuffer` | 主几何 G-buffer 写入（法线、反照率、粗糙度/金属度与深度） |
| `scene/lighting/`（2） | `passes/lighting` | 光源集群（Cluster）网格划分与延迟光照主合成（直接光 + IBL + GI + 阴影 + 天空） |
| `scene/shadow/`（6） | `passes/shadow` | 级联阴影间接命令构建、阴影深度写入（不透明/Alpha 裁剪）、屏幕空间硬/光追阴影与降噪 |
| `scene/ssao/`（2） | `passes/ssao` | 半分辨率环境光遮蔽计算与双边上采样 |
| `scene/ibl/`（7） | `passes/ibl` | 天空捕获、球谐投影/归约/校验、全局探针、镜面预滤波与 BRDF 查表烘焙 |
| `scene/reflection/`（4） | `passes/reflection` | 屏幕空间反射（SSR）光线步进、时域解析、双边合成与历史帧拷贝 |
| `scene/transparent/`（4） | `passes/transparent` | 半透明物体收集、GPU 双调深度排序、前向着色与归集 |
| `scene/ray_tracing/`（3） | `passes/ray_tracing` | 顶层加速结构（TLAS）实例表构建、光追调试视图与按需单射线精确拾取 |
| `scene/gi/cache/`（5） | `passes/gi` | SCGI 表面缓存池的屏幕播种、多跳分配、相机滚动回收、老化淘汰与碎片整理 |
| `scene/gi/estimate/`（5） | `passes/gi` | 自发光三角形收集/CDF 构建、光源清单抽样与表面缓存直接+多跳辐照度估计 |
| `scene/gi/filter/`（2） | `passes/gi` | 世界空间缓存的空间邻域滤波与时域平滑滤波 |
| `scene/gi/screen/`（5） | `passes/gi` | 屏幕空间导引像素选取、1/4 分辨率汇聚、时域稳定、降噪与全分辨率双边上采样 |
| `scene/gi/debug/`（2） | `passes/gi` | SCGI 表面缓存调试覆盖图/方片与体素网格线框 |
| `post/`（9 + 2 LUT） | `passes/post` | 自动曝光、辉光（Bloom）三级滤镜、色调映射上屏、SMAA 抗锯齿与示波器直方图 |
| `overlay/`（4） | `passes/overlay`、`passes/debug_draw` | 界面文字与工具面板叠加绘制、3D 调试线框（光源 Gizmo）与选中物体剪影/外轮廓合成 |

## 编写与热重载约定

- 引用公共片段统一写相对 `common/` 的路径，如 `// #import core/frame`、`// #import post/tonemap_shared`。
- 所有入口着色器的文件名（不含 `.wgsl`）在全目录范围内必须唯一；构建期和运行期热重载共用 `ash_shader_compiler` 按此规则编译与反射校验。
- 运行中直接保存任意入口或 `common/` 下的 `.wgsl` 文件即可自动重编并重建受影响管线；如果改了绑定槽位、入口名或跨端结构体布局，热重载会安全拦截并保留旧管线。
