---
schema: agy-scenes/v1
kind: scene
id: sponza
order: 1
name: Sponza
title: Sponza · 古建筑中庭（默认基准回归场景）
category: indoor
tier: large
status: active
status_label: 现役主力 · 默认进场
default_loader: stream
asset_path: scenes/indoor/sponza/glTF/Sponza.gltf
asset_dir: scenes/indoor/sponza/glTF
exclude_pattern: assets/scenes/
cover: _assets/cover.png
tags: ["默认场景", "古建中庭", "半室外光照", "回归基线", "秒开快测", "Khronos"]
related_steps: ["3", "4", "7.1", "8", "9", "10", "12", "13.15", "14.2", "14.4", "14.5", "15.12", "16", "17", "18.1", "18.4", "19.4"]
source_info:
  origin: KhronosGroup/glTF-Sample-Assets（Models/Sponza/glTF）
  url: https://github.com/KhronosGroup/glTF-Sample-Assets/tree/main/Models/Sponza/glTF
  license: CC BY 4.0（Crytek / Frank Meinl / Khronos Group）
metrics:
  scale_label: 29.8 × 12.5 × 18.3 m（对角线 37.1 m，根节点 scale 0.008）
  meshes: 1
  primitives: 103
  nodes: 104
  materials: 25
  textures: 69
  instances: 103
  approx_disk: 50.25 MiB
highlights:
  - title: 轻量秒开的全流程基线场
    detail: 仅 50.25 MiB、103 图元、69 张文件贴图，流式骨架 2.45 ms 出图，Debug 验证层与着色器热重载均能在秒级完成一轮回归。
  - title: 典型半室外中庭高反差光影
    detail: 露天长条天井斜射强阳光柱，四周被两层阴凉石拱回廊包裹，同屏同时考验直射硬软阴影、深拱廊间接光反弹与暗室曝光平衡。
  - title: 色彩溢色与多材质组合齐全
    detail: 涵盖石砖墙、金属狮头与吊链、垂挂红蓝绿布料帷幔以及 3 份 ALPHA_MODE_MASK 镂空盆栽绿植，一眼即可辨认颜色反弹和材质层次。
  - title: 零离线魔改的标准 glTF 资产
    detail: 直接从 Khronos 官方样例库检出，无需任何转换、无需 alpha/ORM 修复，适合作为资产链路与渲染一致性的“黄金对照组”。
test_capabilities:
  - area: 管线稳定性、热重载与 BRP 回归
    steps: ["14.2", "15.11", "15.12"]
    items:
      - 66 个入口着色器热缓存加载与全量 70 管线并行热重载回归
      - Vulkan Validation Layer + SyncVal 零 VUID / 零同步告警快测
      - 106 个 BRP 远程接口契约、双实例端口（15702 / 15710）与 `/publish` 独立版冒烟
  - area: 半室外光照、阴影与曝光标定
    steps: ["8", "10", "12", "13.15", "17"]
    items:
      - 中庭斜射光柱的 CSM 级联阴影锐度、接触阴影与薄墙防漏光
      - 露天中庭（室外权重 0.88）与深拱廊背光区（室外权重 0.0）SCGI 间接反弹与彩旗溢色
      - 室内 12 倍暗适应自动曝光（key = 0.01305）压降死黑占比同时保住高光不爆
  - area: 调试工具链与交互拾取验证
    steps: ["14.1", "14.4", "14.5", "16"]
    items:
      - 方向光、远程注入点光/聚光的 3D 线框 Gizmo、被挡半透与 2D 矢量徽标
      - 硬件 TLAS 射线拾取（不透明石柱 + 镂空叶片穿透测试）、半透明回退与父节点子树描边
      - 层级树双向定位、GPU 渲染资源只读检查器与贴图显存账单核对
  - area: 后续自然氛围与次世代表面回归
    steps: ["18.1", "18.4", "19.4"]
    items:
      - 阳光斜穿拱廊形成的体积光柱（God Rays）与露天中庭淋雨 / 回廊避雨边界
      - 垂挂红蓝布料帷幔的织物逆光绒毛（Cloth Sheen）与盆栽树叶逆光透射
latest_test:
  date: "2026-12-18"
  stage: 步骤 15.11～15.12 三层重构与分包收官终验
  verdict: pass
  verdict_label: 全绿基线 · 0 VUID
  summary: 在步骤 15.11～15.12 完成三层架构拆 Crate 与渲染分包重命名后，Sponza 在 Release 与 Debug（全开 Validation + SyncVal）下均一次通过：画面中庭石砖、彩旗溢色与深拱廊穹顶层次清晰（死黑占比已由 75.6% 降至 35%～45%），70 管线并行热重载仅 898 ms，Gizmo 与单物体描边增耗均低于 0.04 ms，106/106 BRP 接口与 `/publish` 独立运行版全部全绿。
  metrics:
    - label: Release GPU p50
      value: 5.20～5.23 ms
      note: 15.8 / 15.11 实测（1600×900）
    - label: Release CPU p50
      value: 2.23～2.72 ms
      note: 稳态主线程耗时
    - label: 稳态 VRAM
      value: 632.2 MiB
      note: 0 滞留淘汰图，网格 9.6 MiB + 贴图 76.8 MiB
    - label: 流式进场骨架
      value: 2.45 ms
      note: 与整包加载逐字节一致
    - label: Debug 验证层
      value: 0 VUID / 0 SYNC
      note: 70 管线 / 38 集 / 106 BRP 全绿
    - label: 70 管线并行热重载
      value: 898 ms
      note: 热缓存启动 15.3 ms（66/66 着色器）
  gallery:
    - path: _assets/cover.png
      title: 中庭全景基线（纯净画面）
      caption: Sponza 默认中庭机位实机渲染（14.2 着色器编译优化后基线，暗部拱廊与帷幔色彩层次自然）
      tag: 主基线
    - path: _assets/gizmo-all.png
      title: 四类解析光源 Gizmo 与被挡半透
      caption: 14.4 验收：太阳光束箭头集群、贴柱橙色点光球环、青色聚光内外锥同屏显示，被垂幔遮挡自动半透（增耗仅 +0.024 ms）
      tag: 光源 Gizmo
    - path: _assets/pick-inspector.png
      title: 3D 点选描边与 GPU 资源检查器
      caption: 14.5 验收：点选红色垂幔自动展开实体树并列出实例/材质槽、两帧前可见性、BLAS 就绪与 3 张压缩贴图（增耗 +0.031 ms）
      tag: 点选检查器
    - path: _assets/foliage-outline.png
      title: 镂空植物与吊链像素级精确描边
      caption: 14.5 验收：ALPHA_MODE_MASK 镂空材质按透明通道裁切剪影，外轮廓贴合每一环吊链与叶片，零矩形黑边伪影
      tag: 镂空拾取
  known_issues: []
lighting:
  sun_azimuth_deg: -27.0
  sun_elevation_deg: 27.0
  sun_illuminance: 20000.0
  exposure_key: 0.01305
bookmarks:
  - id: atrium-default
    name: 中庭全景（默认）
    description: 东端沿长轴向西看彩旗、双层拱廊与狮头喷泉，与 ash_renderer 默认进场机位完全一致
    target: [0.0, 3.0, 0.0]
    yaw_deg: 90.0
    pitch_deg: 5.0
    radius: 5.0
    default: true
  - id: arcade-shadow
    name: 一层深拱廊背光
    description: 检查室内间接光反弹（SCGI）、薄墙防漏光、12 倍暗适应曝光与拱柱软阴影过渡
    target: [-4.5, 2.2, 4.2]
    yaw_deg: 135.0
    pitch_deg: 8.0
    radius: 4.5
  - id: upper-gallery
    name: 二层回廊向东俯瞰
    description: 从西侧二层拱廊向东俯瞰中庭，检查高反差天光对比、上层立柱阴影与透视层次
    target: [0.0, 6.2, 0.0]
    yaw_deg: -90.0
    pitch_deg: 10.0
    radius: 5.5
  - id: curtain-foliage
    name: 红蓝帷幔与镂空绿植近景
    description: 检验布料法线、MASK 镂空植物拾取描边以及后续步骤 19.4 织物逆光绒毛（Cloth Sheen）
    target: [1.2, 3.2, -2.5]
    yaw_deg: 45.0
    pitch_deg: 4.0
    radius: 3.8
acquisition:
  summary: 从 KhronosGroup/glTF-Sample-Assets 稀疏检出 Models/Sponza/glTF 到 assets/scenes/indoor/sponza/glTF，零离线后处理，开箱即用。
  commands:
    - label: 稀疏检出 Sponza 资产（PowerShell）
      cmd: "git clone --filter=blob:none --no-checkout --depth 1 https://github.com/KhronosGroup/glTF-Sample-Assets.git .temp/_sponza_fetch; git -C .temp/_sponza_fetch sparse-checkout set Models/Sponza/glTF; git -C .temp/_sponza_fetch checkout; New-Item -ItemType Directory -Force -Path assets/scenes/indoor/sponza | Out-Null; Copy-Item -Recurse -Force .temp/_sponza_fetch/Models/Sponza/glTF assets/scenes/indoor/sponza/glTF; Remove-Item -Recurse -Force .temp/_sponza_fetch"
    - label: 启动渲染器（默认即加载 Sponza）
      cmd: "cargo run -p ash_renderer --bin ash_renderer --release -- --scene scenes/indoor/sponza/glTF/Sponza.gltf"
    - label: 运行 Sponza 一键基线压测脚本
      cmd: "python tools/scene_sponza.py"
summary: ash_renderer 默认进场与秒级全流程回归基线：50 MiB / 103 图元秒开加载，半室外中庭兼顾直射光柱、深拱廊间接光反弹、红蓝帷幔与镂空绿植，最新 15.12 验收全绿（GPU 5.20 ms / 0 VUID）。
updated_at: "2026-12-20"
---

# Sponza · 古建筑中庭（默认基准回归场景）

![Sponza 中庭全景基线](_assets/cover.png)

## 场景特点

Sponza 来自 Khronos 官方 glTF 样例库，是 `ash_renderer` 的**默认进场场景**与全项目日常开发的第一道“黄金基线”：

- **体量轻、秒开回归**：整套资产仅 `50.25 MiB`（71 个文件），包含 `1` 个网格拆出的 `103` 个图元、`25` 份材质和 `69` 张贴图，流式进场骨架耗时仅 **`2.45 ms`**，Debug + Vulkan 验证层下也能几秒内完成一轮启动、调参、热重载与退场校验。
- **半室外高反差空间**：通过根节点 `scale = 0.008` 缩放到约 **`29.8 × 12.5 × 18.3 m`**（对角线 `37.1 m`）真实古建尺寸。中庭顶部露天、四周为两层深石拱回廊，同时拥有强斜射日光柱与低照度阴凉穹顶，非常适合暴露曝光压暗、薄墙漏光和间接光能量不足的问题。
- **材质组合经典且无魔改**：涵盖石砖墙、抛光地面、金属吊链与狮头、大片红/蓝/绿垂挂布料帷幔以及 3 份 `ALPHA_MODE_MASK` 镂空盆栽植物；原样检出即零告警加载，无需任何离线脚本修补。

## 可以测试什么

| 测试维度 | 具体验证内容 | 对应开发步骤 |
|---|---|---|
| **管线与架构基线** | 66 个入口着色器热缓存、70 管线并行热重载、38 组描述符集布局契约、106 个 BRP 接口、Debug Validation + SyncVal 零告警、`/publish` 独立发布版端口隔离（`:15710`） | 步骤 3～5、14.2、15.11、15.12 |
| **半室外光照与阴影** | 中庭直射光柱 CSM 级联阴影、接触阴影、薄墙零漏光；露天中庭（室外权重 `0.88`）与深拱廊（室外权重 `0.0`）的 SCGI 间接反弹与彩旗溢色；12 倍室内暗适应自动曝光（`key = 0.01305`） | 步骤 8、10、12、13.15、17 |
| **流式与驻留基线** | 103 图元 / 69 文件贴图静态环游零重传、流式与整包逐字节一致校验、1/3 显存预算淘汰与恢复闭环（`tools/scene_sponza.py`） | 步骤 7.1、14.3 |
| **编辑器与调试工具** | 方向光/点光/聚光 3D 线框 Gizmo 与遮挡半透；硬件 TLAS 单射线拾取（含盆栽 128 叶片命中 / 5 透明缝穿透）、单通道描边、父节点子树描边、层级树定位与 GPU 贴图显存账单 | 步骤 14.1、14.4、14.5、16 |
| **后续专项回归** | 阳光斜穿拱廊的体积光柱（God Rays）、露天中庭淋雨 / 拱廊避雨遮蔽分界、垂挂布料帷幔的逆光绒毛（Cloth Sheen） | 步骤 18.1、18.4、19.4 |

## 最新测试效果（截至 2026-12-18 · 步骤 15.12）

- **性能与显存（1600×900）**：
  - **Release（`15.8` / `15.11`）**：GPU 全帧 p50 **`5.20～5.23 ms`**，CPU 主线程 p50 **`2.23～2.72 ms`**，稳态 VRAM **`632.2 MiB`**（网格池 `9.61 MiB` + 69 张贴图 `76.82 MiB`，0 滞留淘汰图）。
  - **Debug + Validation + SyncVal（`15.12`）**：GPU p50 `5.32 ms` / CPU p50 `4.55 ms`，66/66 着色器热缓存加载 **`15.3 ms`**，70 管线并行热重载 **`898 ms`**，106/106 BRP 接口全过，全程 **0 VUID / 0 SYNC / 0 ERROR**，正常退出码 0。
  - **独立发布版（`/publish`）**：单 exe `63.0 MB`、0 外挂 DLL、自动切换至 BRP `:15710`、仅读同级 `shaders/`（`24.97 ms`），与开发实例并行互不冲突。
- **画面与交互实测表现**：
  - **光照与曝光（`13.15` 5 机位终验）**：中庭默认死黑占比由 `75.6%` 降至 **`35%～45%`**，暗部石砖与深拱廊穹顶浮雕层次清晰；中庭保留 0.88 室外暖金日照，拱廊深处自动平滑退回中性白平衡，无假蓝天倒灌。
  - **流式加载（`14.3`）**：骨架 `2.45 ms` 出场，最终几何与贴图字节与整包模式完全一致（`10,077,060 B` / `80,546,816 B`）；压至 `20 MiB` 1/4 贴图预算时 69/69 张贴图零白图。
  - **Gizmo 与点选描边（`14.4` / `14.5`）**：开启四类解析光源 Gizmo 仅增耗 `+0.024 ms`；单物体硬件 Scissor 描边仅增耗 `+0.031 ms`，红帷幔与镂空吊链轮廓严丝合缝。
- **当前状态结论**：✅ **全绿健康基线**，无阻塞性缺陷；步骤 17 优化大世界 CSM 精度与 SCGI 表面缓存后，将作为“零回退”必测对照组复跑。

### 实测截图归档

![Sponza 四类光源 Gizmo 与被挡半透](_assets/gizmo-all.png)

![Sponza 点选描边与 GPU 渲染资源检查器](_assets/pick-inspector.png)

![Sponza 镂空材质精确外轮廓](_assets/foliage-outline.png)

## 资产核对与注意事项

- **落位路径**：`assets/scenes/indoor/sponza/glTF/Sponza.gltf`（共 71 个文件：1 `.gltf` + 1 `.bin` + 65 `.jpg` + 4 `.png`）
- **文件指纹**：`Sponza.gltf` 为 `167,176` B（SHA-256 `646c10cbc8fab990ca29f363e90e2d65155f3a3569506852eb1434a9465b9501`），`Sponza.bin` 为 `9,528,220` B
- **材质与贴图明细**：25 份材质（22 `OPAQUE`、3 `MASK`），引用 69 张文件贴图（容器含 2 张内置兜底图共 71 槽）
- **Git 排除**：已写入 `.git/info/exclude`（`assets/scenes/`）
- **延伸参考**：[测试场景资产获取与处理](../../笔记/宿主与场景/测试场景资产获取与处理.md) ｜ [步骤 14.5 验收记录](../../开发步骤/14-工具和加载优化/14.5-场景物体点选描边与层级面板联动/README.md) ｜ [步骤 15.12 收官记录](../../开发步骤/15-代码可阅读性和易拓展性/15.12-三层架构与渲染分包规范重命名/README.md)
