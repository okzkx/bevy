---
schema: agy-scenes/v1
kind: scene
id: zero-day
order: 2
name: Zero Day
title: Zero Day · 500 MB 科幻密闭机房（大规模流送与室内光影担当）
category: indoor
tier: large
status: active
status_label: 现役主力 · 规模与室内压测
default_loader: stream
asset_path: scenes/indoor/zero_day/zero_day_measure_one.glb
asset_dir: scenes/indoor/zero_day
exclude_pattern: assets/scenes/
cover: _assets/cover.png
tags: ["密闭室内", "500MB单GLB", "7159图元", "自发光GI", "流送压测", "细金属反射"]
related_steps: ["7.2", "13.12", "13.13", "13.14", "13.15", "14.3", "14.4", "14.5", "15.8", "15.11", "16", "17.1", "17.2", "18.2", "18.4", "18.6"]
source_info:
  origin: Beeple / NVIDIA ORCA → bevyengine/bevy_asset_files（Release zero-day-1.0）
  url: https://github.com/bevyengine/bevy_asset_files/releases/tag/zero-day-1.0
  license: CC BY 4.0
metrics:
  scale_label: 76.8 × 3.4 × 8.3 m 狭长密闭机房走廊（对角线 77.3 m）
  meshes: 7159
  primitives: 7159
  nodes: 8507
  materials: 166
  textures: 358
  instances: 7159
  approx_disk: 476.90 MiB
highlights:
  - title: 单文件 500 MB 与 7,159 独立图元极限密度
    detail: 单个 .glb 包含 8,507 节点（运行态展开 16,260 个 ECS 实体）、7,159 独立网格与 358 张内嵌高清贴图，是检验流式进场、GPU 间接绘制与层级树性能的头号压测场。
  - title: 全密闭单层双面薄壳结构
    detail: 整条 76.8 m 机房走廊的天花板和外墙多为薄壳单层几何，室外阳光、天光高光或雨雪只要存在一丝穿透缺陷就会立刻穿帮，是“室内防漏光”的严苛考场。
  - title: 230 处自发光面光源主导室内照明
    detail: 资产默认不带解析点光/聚光，室内明暗几乎全由 230 个自发光图元（6,025 个发光三角形）的灯带与屏幕支撑，直接考验自发光功率重要性采样与细体素 GI。
  - title: 密集细金属管线、控制台与凹凸地垫
    detail: 走廊遍布低粗糙度拉丝钢、双机械臂、细金属格栅与高频凹凸八角地垫，既检验室内金属反射不倒灌假蓝天，也直击高频边缘抗锯齿（TAA）与 SSR 质量短板。
test_capabilities:
  - area: 超大规模流式进场与显存预算淘汰
    steps: ["7.2", "14.3", "16"]
    items:
      - 500 MB 单 GLB 仅读头部秒出骨架（72 ms < 100 ms 目标），彻底消除传统整包加载黑屏卡死
      - 按视距分批后台解码与 BCn 缓存压缩，0.8 s 出首批清晰画面、9.19 s 全量收敛
      - 1/4 贴图预算（82.6 MiB）稳压至 79.4 MiB 零白图，以及 1/4 网格预算走廊五站推进零幽灵绘制
  - area: 密闭室内物理光照与曝光协同
    steps: ["13.12", "13.13", "13.14", "13.15"]
    items:
      - 单层双面屋顶防太阳穿墙漏光（漏光占比压至 0.33%）与 64 射线室外权重锁死 0.0（6500 K 中性）
      - 根治室内金属灯区倒灌室外蓝天高光，平滑衔接本地 GI 基底与屏幕空间反射
      - 自发光功率重要性采样（NEE + MIS）与 SCGI 自动切至 0.25 m / 5 级细体素，配合 12 倍室内暗适应曝光
  - area: 海量实体工具链与交互性能
    steps: ["14.4", "14.5"]
    items:
      - 230/230 自发光图元辐射功率聚合筛选（5% 聚焦 32 处主力灯板、25% 收束 15 处核心主灯）
      - 16,260 实体层级树单帧展开深层父链（如 PANEL_4 → Mesh.1854.0）并精准居中高亮
      - 大量实例 TLAS 硬件射线拾取、单物体描边噪声级耗时与 `camera_guard` 自动屏蔽内嵌相机
  - area: 后续画质专项与抗锯齿验证
    steps: ["17.1", "17.2", "18.2", "18.4", "18.6"]
    items:
      - 步骤 17.1/17.2：流式加载中段防 GI 闪烁与狭窄室内低矮走廊防体素自相交黑格
      - 步骤 18.2/18.4：0° 及负仰角日照衰减消除细缝漏光（F36）、密闭室内零漏雨零积雪
      - 步骤 18.6 + 外置 #20：高频细金属格栅/灯条边缘 TAA 抗锯齿与凹凸地垫 SSR 颗粒治理（F35）
latest_test:
  date: "2026-12-18"
  stage: 步骤 15.8 / 15.11 三场景回归与验证层终验
  verdict: pass
  verdict_label: 核心全绿 · 0 VUID
  summary: 在 15.8 与 15.11 三场景回归中，500 MB zero_day 的 Release GPU 中位耗时优化至 4.36 ms（优于 15.5 基线 5.06 ms），Debug 全开 Vulkan Validation + SyncVal 挂载全部 7,159 实例与 357 张贴图保持 0 VUID / 0 SYNC；流式骨架 72 ms 出场、1/4 贴图预算零白图；13.15 八机位实拍确认屋顶防漏光、6500 K 室内中性色与零蓝天反射倒灌全部稳定，仅留两项已登记边界待优项（F35/F36）。
  metrics:
    - label: Release GPU p50
      value: 4.36 ms
      note: 15.8 实测（较 15.5 的 5.06 ms 提速）
    - label: Release CPU p50
      value: 2.07 ms
      note: 7,159 实例单次间接绘制
    - label: 稳态 VRAM
      value: 2,228.5 MiB
      note: 网格 297 MiB + 贴图 330 MiB（1/4 预算可压至 79.4 MiB）
    - label: 流式骨架 / 收敛
      value: 72 ms / 9.19 s
      note: 0.80 s 出首批画面与低清贴图
    - label: SCGI 自适应规格
      value: 0.25 m · 5 级
      note: 池占用 22.8%，GI 中位 1.08 ms
    - label: Debug 验证层
      value: 0 VUID / 0 SYNC
      note: 15.11 全量 7,159 实例 / 357 贴图通过
  gallery:
    - path: _assets/cover.png
      title: 密闭走廊 5% 功率主力自发光灯板与直方图
      caption: 14.4 验收：准确识别 230/230 自发光图元并按 5% 功率阈值筛选出 32 处主力灯板，室内 6500 K 中性曝光与直方图正常
      tag: 室内自发光
    - path: _assets/emissive-mix.png
      title: 25% 核心灯板叠加点光与聚光同屏区分
      caption: 14.4 验收：25% 门槛聚焦 15 处核心主灯，同屏叠加测试点光球环与青色聚光锥，遮挡半透清晰且稳跑 59 FPS
      tag: 混合光源
    - path: _assets/pick-inspector.png
      title: 16,260 实体深层树联动与 GPU 资源核验
      caption: 14.5 验收：点击机房护板一帧展开 PANEL_4 → Mesh.1854.0，完整对账实例槽 #6792、4882 顶点、BLAS 就绪与 1.55 MiB 贴图
      tag: 海量树点选
    - path: _assets/streaming-final.png
      title: 500 MB 单文件 GLB 76.8 m 全长流式收敛态
      caption: 14.3 验收：72 ms 秒出全长 8,507 节点骨架、9.19 s 全量收敛，展示整条密闭科幻走廊的外壳尺度与监控面板
      tag: 流式全长
  known_issues:
    - id: F35
      severity: medium
      title: 凹凸八角地垫微法线边缘开启 SSR 有轻微颗粒噪点
      detail: 在 13.15 多机位终验中确认：高频凹凸金属地垫在屏幕空间反射（SSR）下边缘存在细颗粒感，属于低粗糙度微法线采样抖动，规划随外置 #20（反射质量优化）与步骤 18.6 TAA 联合解决。
      target_step: 外置 #20 + 步骤 18.6
    - id: F36
      severity: low
      title: 太阳硬压至 0.0° 绝对地平线时面板细缝偶发水平漏光
      detail: 当前太阳仰角为 0.0° 时仍维持 20,000 lx 满日照，掠射下默认 CSM 在薄板接缝处会出现细水平光线（常规 27°/60° 日照完全无此现象），规划随步骤 18.2 放开负仰角与地平线日照衰减根治。
      target_step: 步骤 18.2
    - id: "17.1"
      severity: medium
      title: 流式分批进场中途存在短时 GI 闪烁
      detail: 后台贴图与网格分批送入期间，SCGI 仍会把贴图升级误判为整场大变动而反复降格重启，归入步骤 17.1 统一修复。
      target_step: 步骤 17.1
lighting:
  sun_azimuth_deg: -27.0
  sun_elevation_deg: 27.0
  sun_illuminance: 20000.0
  exposure_key: 0.01305
bookmarks:
  - id: corridor-main
    name: 主机房走廊内景（默认 · 原厂机位）
    description: 按模型内嵌 DynamicCamera2 反解的真实走廊内视角（眼位 x=13.35, y=-0.36 沿 -X 纵览机房），避免落在密闭外壳之外
    target: [8.35, -0.36, 0.0]
    yaw_deg: 90.0
    pitch_deg: 0.0
    radius: 5.0
    default: true
  - id: central-arms
    name: 中央双机械臂与控制台
    description: 贴近走廊中段双机械臂、深色控制台与八角地垫，检验室内零蓝天反光倒灌、拉丝钢高光与 F35 地垫反射颗粒
    target: [-2.0, -0.1, 0.0]
    yaw_deg: 90.0
    pitch_deg: 3.0
    radius: 5.5
  - id: deep-corridor
    name: 深处低照度廊道与侧灯舱
    description: 检查纯自发光驱动的暗室 12 倍自动曝光、0.25 m 细体素 GI 均匀度以及薄墙零漏光
    target: [-16.0, -0.2, 0.0]
    yaw_deg: 90.0
    pitch_deg: 2.0
    radius: 5.5
  - id: exterior-shell
    name: 76.8 m 走廊外壳俯瞰（流式观察位）
    description: 模拟 auto_frame_scene 远距俯瞰整条 76.8 m 机房外壳，适合直观观察流式加载从中心向两端分批刷出过程
    target: [4.44, 0.33, 0.0]
    yaw_deg: 0.0
    pitch_deg: 30.0
    radius: 116.0
acquisition:
  summary: 从 bevyengine/bevy_asset_files Release 直链下载单个 476.90 MiB 的 .glb 文件到 assets/scenes/indoor/zero_day/，零离线转换；首次运行后自动在 assets/bcn_cache/ 生成 BCn 磁盘缓存。
  commands:
    - label: 下载 zero_day_measure_one.glb（PowerShell）
      cmd: "New-Item -ItemType Directory -Force -Path assets/scenes/indoor/zero_day | Out-Null; curl.exe -L --fail --retry 3 -C - -o assets/scenes/indoor/zero_day/zero_day_measure_one.glb https://github.com/bevyengine/bevy_asset_files/releases/download/zero-day-1.0/zero_day_measure_one.glb"
    - label: 以流式加载启动 Zero Day
      cmd: "cargo run -p ash_renderer --bin ash_renderer --release -- --scene scenes/indoor/zero_day/zero_day_measure_one.glb --scene-loader stream"
    - label: 运行 Zero Day 规模与预算压测脚本
      cmd: "python tools/scene_zero_day.py"
summary: 476.90 MiB 单文件 GLB 全密闭科幻机房（7,159 图元 / 16,260 实体 / 358 内嵌贴图 / 230 自发光面），是流式进场、紧预算淘汰与密闭室内光影的头号压测场，最新 15.8/15.11 实测 GPU 4.36 ms / 0 VUID。
updated_at: "2026-12-20"
---

# Zero Day · 500 MB 科幻密闭机房

![Zero Day 密闭走廊自发光与直方图实测](_assets/cover.png)

## 场景特点

`zero_day_measure_one.glb` 源自 Beeple / NVIDIA ORCA 并由 Bevy 官方打包成单文件 `.glb`，是三场景里**网格与实体密度最高、封闭性最极端**的室内压测场：

- **超高图元与实体密度**：单文件体积达 **`476.90 MiB`**（`500,069,208 B`），包含 **`7,159`** 个独立网格/图元、**`8,507`** 个场景节点（运行态展开 **`16,260`** 个 ECS 实体）、`166` 份材质（全 `OPAQUE`）与 **`358`** 张内嵌贴图。相比 Sponza 的 103 图元，规模直接放大近 **70 倍**。
- **76.8 m 狭长密闭单层薄壳**：世界包围盒为 **`[-33.96, -1.38, -4.15]` ～ `[42.84, 2.05, 4.14]`**（长 `76.8 m`、宽 `8.3 m`、净高仅 `3.43 m`）。外墙与屋顶多为单层双面薄片，默认 `auto_frame_scene` 会把相机停在外壳之外，进入走廊内部才能看到全貌（本档案默认机位已按原厂内嵌相机 `DynamicCamera2` 校准到走廊内部）。
- **纯自发光驱动 + 高频金属细节**：场景自带 **`230`** 个自发光图元（`6,025` 个发光三角形），没有任何点光或聚光；室内充斥低粗糙度金属管线、双机械臂、深色控制台与高频凹凸八角地垫，对室内 GI、自动曝光、高光遮蔽与抗锯齿极其苛刻。

## 可以测试什么

| 测试维度 | 具体验证内容 | 对应开发步骤 |
|---|---|---|
| **大规模流式进场与驻留淘汰** | 500 MB 单 `.glb` 仅读 JSON 头部秒出骨架（目标 `< 100 ms`）、按视距分批后台构网与 BCn 压缩、1/4 贴图预算零白图、1/4 网格预算走廊推进零幽灵绘制 | 步骤 7.2、14.3、16 |
| **密闭室内光影与防漏光** | 单层双面屋顶防太阳穿墙漏光；64 射线室外权重锁死 `0.0` 保持 6500 K 中性白平衡并根治金属区蓝天高光倒灌；自发光 NEE + MIS 采样与 SCGI `0.25 m / 5 级` 细体素自适应；12 倍暗室自动曝光 | 步骤 13.12～13.15 |
| **海量实体编辑器与交互** | 230 处自发光面光源按辐射功率双门槛聚合筛选（防满屏线框叠糊）；16,260 实体层级树搜索、单帧深层父链展开与硬件 TLAS 点选描边；`camera_guard` 拦截内嵌相机防止单相机契约崩溃 | 步骤 14.4、14.5 |
| **后续专项攻坚** | 流式进场防 GI 闪烁（`17.1`）、窄缝低矮室内防体素黑格（`17.2`）、0°/负仰角日照衰减治细缝漏光（`F36` / `18.2`）、密闭室内零漏雨零积雪（`18.4`）、细金属与凹凸地垫 TAA + SSR 颗粒治理（`F35` / `18.6` / 外置 `#20`） | 步骤 17.1、17.2、18.2、18.4、18.6 |

## 最新测试效果（截至 2026-12-18 · 步骤 15.8 / 15.11）

- **性能与显存（1600×900）**：
  - **Release（`15.8`）**：GPU 全帧 p50 **`4.360 ms`**（较 `15.5` 基线 `5.063 ms` 明显提速），CPU 主线程 p50 **`2.071 ms`**，稳态 VRAM **`2,228.5 MiB`**（常驻网格 `297.0 MiB` + 357 张贴图 `330.3 MiB`）。
  - **Debug + Validation + SyncVal（`15.11`）**：完整挂载 `7,159` 实例、`357` 贴图、`166` 材质槽，全程 **0 VUID / 0 SYNC / 0 ERROR**，退出码 0。
- **流式进场与紧预算压测（`14.3`）**：
  - 仅读头部 **`72.04 ms`** 秒出 8,507 节点骨架，**`0.80 s`** 呈首批几何与低清贴图，**`9.19 s`** 全量 7,159 网格 + 357 高清贴图收敛完毕。
  - 将贴图预算压至全量 1/4（`82.6 MiB`）后，实占稳定压在 **`79.4 MiB`** 且 **0 张白图**，放开预算自动无感升回高清。
- **室内光影终验（`13.12`～`13.15` 八机位复核）**：
  - 屋顶穿墙漏光占比由 `14.82%` 压降至 **`0.33%`**；8 个室内机位室外权重恒为 **`0.0`**、色温锁死 `6500 K`，中央双机械臂与控制台的惨白/泛蓝假天光亮斑彻底根除。
  - SCGI `auto_volume` 单次自适应至 **`0.25 m / 5 级 / 128 m`**（池占用 `22.8%`，GI 中位 `1.077 ms`，移动零重建）；常规室内机位自动曝光稳落 **`2.67～9.51×`**，最暗廊道端轻触 `12×` 上限中灰 `0.178`、高光裁切 `0.0%`。
- **交互工具验收（`14.4` / `14.5`）**：
  - 自发光 Gizmo 识别全部 `230/230` 图元（5% 阈值聚焦 32 处主力灯板，25% 聚焦 15 处核心主灯）；点击护板 `Mesh.1854.0 #10222` 一帧展开 `PANEL_4` 父链并居中高亮，描边增耗落入噪声级（`-0.160 ms`）。
- **诚实记录的已知待优化项**：
  1. **`F35`（中，归属外置 `#20` + 步骤 `18.6`）**：凹凸八角地垫等高频微法线表面开启 SSR 时，边缘存在细微颗粒感噪点。
  2. **`F36`（低，归属步骤 `18.2`）**：手动把太阳硬压到 `0.0°` 绝对地平线时，由于当前 `0°` 仍保留 `20,000 lx` 满日照，薄板细缝在 CSM 下会出现细水平漏光线（常规 `27°`/`60°` 完全无此现象）。
  3. **流式进场短时闪烁（中，归属步骤 `17.1`）**：网格与贴图后台分批到位期间，SCGI 偶发短时重采样闪烁。

### 实测截图归档

![zero_day 主力自发光与点光聚光同屏](_assets/emissive-mix.png)

![zero_day 深层实体树自动展开与 GPU 资源检查器](_assets/pick-inspector.png)

![zero_day 500 MB 单文件 GLB 走廊全长流式收敛态](_assets/streaming-final.png)

## 资产核对与注意事项

- **落位路径**：`assets/scenes/indoor/zero_day/zero_day_measure_one.glb`（单文件，`500,069,208` B / `476.90 MiB`）
- **内嵌相机保护**：文件含 1 个内嵌相机 `DynamicCamera2`（节点 #3020），由 `ash_scene` 的相机卫兵自动隔离，确保渲染器唯一宿主相机不冲突。
- **BCn 缓存说明**：首次加载会自动在 `assets/bcn_cache/`（已由 `.gitignore` 忽略）异步压缩并落盘 358 张贴图缓存，二次启动将直接命中磁盘缓存大幅加速。
- **Git 排除**：已写入 `.git/info/exclude`（`assets/scenes/`）
- **延伸参考**：[测试场景资产获取与处理](../../笔记/宿主与场景/测试场景资产获取与处理.md) ｜ [步骤 13.15 室内光照终验](../../开发步骤/13-全项目分模块重构/13.15-室内曝光标定、TOD协同与三场景光照终验/README.md) ｜ [步骤 14.3 流式进场验收](../../开发步骤/14-工具和加载优化/14.3-大场景分批流式进场与Mipmap流送/README.md)
