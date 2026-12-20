---
schema: agy-scenes/v1
kind: scene
id: emerald-square-day
order: 3
name: Emerald Square Day
title: Emerald Square Day · 晴日现代商业街区（户外大世界与光影精修主战场）
category: outdoor
tier: large
status: active
status_label: 现役主力 · 户外大世界
default_loader: stream
asset_path: scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf
asset_dir: scenes/outdoor/emerald_square_day
source_path: assets/external/orca/EmeraldSquare_v4_1/EmeraldSquare_Day.fbx
exclude_pattern: assets/scenes/
cover: _assets/cover.png
tags: ["城市街区", "户外大场景", "344米尺度", "2K贴图流送", "CSM/SCGI精修", "ORCA"]
related_steps: ["12.3", "12.4", "13.15", "14.3", "14.4", "14.5", "15.8", "15.11", "16", "17.1", "17.2", "17.3", "18.1", "18.4", "19.2"]
source_info:
  origin: NVIDIA ORCA（Open Research Content Archive · EmeraldSquare_v4_1）
  url: https://developer.nvidia.com/emerald-square
  license: CC BY 4.0（NVIDIA / Nicholas Hull, Nir Benty, Timmy Chung）
metrics:
  scale_label: 230.1 × 113.2 × 230.2 m 城市商业街区（对角线 344.6 m）
  meshes: 159
  primitives: 278
  nodes: 1035
  materials: 220
  textures: 336
  instances: 2476
  approx_disk: 834.64 MiB
highlights:
  - title: 344.6 m 真实城市大尺度与高低错落建筑群
    detail: 包围盒跨度 230 × 113 × 230 m，涵盖地标钟楼、环绕商铺立面、中心街心公园、双黄线柏油路、人行道与公交车，对大世界阴影覆盖与广域 GI 提出真实挑战。
  - title: 336 张高清 2K 贴图（1.33 GiB 显存体量）
    detail: 磁盘占用 834.64 MiB、全量展开占约 1.33 GiB 贴图显存，是验证渐进式 Mipmap 流送、1/4 紧预算立省 1 GiB 显存以及“飞越街区以远换近置换”的最佳考场。
  - title: 220 份全通道材质覆盖不透明、镂空与半透明玻璃
    detail: 经仓内四步流水线修正后包含 182 份 OPAQUE、29 份 MASK 镂空行道树与栏杆、9 份 BLEND 咖啡厅玻璃大堂，一图同时验延迟通道、镂空阴影与半透明排序。
  - title: 户外高强度晴日与楼影强明暗对比
    detail: 自动切换为 55°/135°/100,000 lx 晴日太阳与户外曝光 key = 0.028，大面积平整柏油路与阳光人行道最容易暴露 CSM 级联断层、斜条纹与 SCGI 体素方块感。
test_capabilities:
  - area: 大世界 CSM 阴影与 SCGI 专项精修（步骤 17 头号考场）
    steps: ["12.3", "12.4", "17.1", "17.2", "17.3"]
    items:
      - 步骤 17.1：验证流式进场期间贴图升高清零闪烁，以及微调太阳 0.2°～2° 不再触发全屏方块闪跳与 IBL 回马枪
      - 步骤 17.2：在柏油路大面积阴影区彻底消灭 0.5 m「一格黑一格白」SCGI 表面缓存方块感与孤立黑格
      - 步骤 17.3：将 CSM 最细近级联从 ~7.7 m 拉远至 16～22 m 消除跨级跳变，清掉人行道树影与雨棚边的斜条纹与磨砂颗粒
  - area: 贴图 Mipmap 紧预算流送与动态置换
    steps: ["14.3", "16"]
    items:
      - 对比流式（5.54 s 全高清、零冻结）与整包（12.93 s、含 3.93 s 主线程卡死）的进场体感差距
      - 压至 1/4 贴图预算（332.8 MiB）立省 ~1.0 GiB 显存且 333/333 张贴图零白图
      - 相机从广场一角飞到对角验证“近处升级高清 + 远处降级尾 Mip”动态置换且静止零抖动
  - area: 户外强日照、黄昏氛围与玻璃室内穿透
    steps: ["13.15", "14.4", "14.5"]
    items:
      - 户外室外权重 1.00（晴天正午 + 8° 黄金黄昏）与咖啡厅玻璃大堂室内权重 0.00 的自然过渡
      - 大尺度 2,476 实例下的远距光源徽标平滑淡出防拥挤、大屋顶平滑按 F 拉距聚焦与 2K 贴图显存账单
  - area: 后续多天气与树叶次表面散射验证
    steps: ["18.1", "18.4", "19.2"]
    items:
      - 城市大气雾与斜射体积光、雨天柏油路积水 SSR 倒影与商铺雨棚防穿雨遮蔽
      - 公园与行道树冠在晴日逆光下的树叶双面透绿（Foliage SSS）
latest_test:
  date: "2026-12-18"
  stage: 步骤 15.8 / 15.11 三场景终验 + 步骤 17 缺陷勘查
  verdict: pass_with_issues
  verdict_label: 功能全绿 · 待专项精修
  summary: 在 15.8 / 15.11 回归中，Emerald Square Day 功能、性能、流式加载与同步安全全部全绿（Release GPU p50 5.34 ms、Debug Validation + SyncVal 0 VUID / 0 SYNC、热启 5.54 s 全高清比整包快 2.3×、1/4 预算省 1 GiB 显存且动态换图稳如磐石）；同时，实机漫游暴露出的 3 类典型大世界光影观感硬伤已完整定位并独立立案为步骤 17（17.1～17.3）集中攻克。
  metrics:
    - label: Release GPU p50
      value: 5.34 ms
      note: 15.8 实测（较 15.5 的 6.03 ms 提速）
    - label: Release CPU p50
      value: 2.74 ms
      note: 2,476 实例单次间接绘制
    - label: 稳态 VRAM
      value: 2,226.5 MiB
      note: 贴图全量 1.33 GiB（1/4 预算压至 332.6 MiB）
    - label: 热启流式全高清
      value: 5.54 s
      note: 骨架 9.6 ms，比整包 12.93 s 快 2.3×
    - label: 1/4 预算动态换图
      value: "+19 HD / -17 尾"
      note: 333/333 零白图，稳压 330.0 MiB
    - label: Debug 验证层
      value: 0 VUID / 0 SYNC
      note: 15.11 全量 2,476 实例 / 323 活跃贴图通过
  gallery:
    - path: _assets/cover.png
      title: 商业广场 1/4 贴图预算近景漫游（主封面）
      caption: 14.3 验收：332.8 MiB 紧预算（立省 ~1 GiB 显存）下 333/333 张贴图全部在场零白图，钟楼、商铺与街心公园细节完整
      tag: 紧预算漫游
    - path: _assets/streaming-hd.png
      title: 344 m 整街区 5.54 s 热启全高清终态
      caption: 14.3 验收：骨架 9.6 ms 出场、0.5 s 出首批建筑、5.54 s 全量 278 网格与 336 张高清贴图到位且与整包逐字节一致
      tag: 全街区终态
    - path: _assets/budget-swap.png
      title: 飞越对角触发动态以远换近贴图置换
      caption: 14.3 验收：在预算顶满状态下飞向街区另一端，自动触发 +19 张新近景升高清、-17 张新远景降尾 Mip，显存稳控 330.0 MiB
      tag: 动态置换
    - path: _assets/streaming-early.png
      title: 流式进场 0.5 s 首批建筑渐进刷出
      caption: 14.3 验收：摆脱整包加载 3.93 s 主线程卡死，流式加载器按视距从近到远边渲染边流送，窗口全程顺滑可交互
      tag: 流式进场
  known_issues:
    - id: "17.1"
      severity: high
      title: 流式进场与微调太阳 0.2°～2° 引发全局光照反复闪烁
      detail: 贴图升高清误触发 SCGI 整场剧变门控，且微调太阳按比特位一刀切重置 16 帧历史并叠加 IBL 0.1 s 滞后重烘造成二次回马枪闪跳。
      target_step: 步骤 17.1
    - id: "17.2"
      severity: high
      title: 柏油路等静态阴影面出现 0.5 m「一格黑一格白」体素方块感
      detail: 射线起点抬升偏小与坏锚点锁死产生孤立自相交黑格，默认过早冻结叠加世界侧 4 点偏斜滤波与硬切单格查表，令平地阴影明显可见半米格纹。
      target_step: 步骤 17.2
    - id: "17.3"
      severity: high
      title: CSM 近级联过短（~7.7 m）跳变明显，人行道与雨棚带斜条纹与磨砂噪点
      detail: 默认最细级联在 7.7 m 外就掉入粗级联导致树影跨级跳变；着色器把带微凹凸的法线贴图喂给阴影偏置、PCSS 遮挡搜索漏斜率补偿且中档关闭双边去噪，打出规律斜纹与磨砂颗粒。
      target_step: 步骤 17.3
lighting:
  sun_azimuth_deg: 135.0
  sun_elevation_deg: 55.0
  sun_illuminance: 100000.0
  exposure_key: 0.028
bookmarks:
  - id: plaza-roam
    name: 广场与钟楼近景俯瞰（默认）
    description: 商业广场与地标钟楼主视角，兼顾公园绿地、双黄线街道、高层建筑立面与晴日阴影层次
    target: [0.0, 12.0, 0.0]
    yaw_deg: 35.0
    pitch_deg: 24.0
    radius: 95.0
    default: true
  - id: sidewalk-csm
    name: 人行道树影与雨棚近景
    description: 步骤 17.3 重点验收机位：贴近人行道与行道树，核对 CSM 近级联拉远、跨级平滑与消除斜条纹/磨砂颗粒
    target: [12.0, 2.0, -8.0]
    yaw_deg: 110.0
    pitch_deg: 12.0
    radius: 16.0
  - id: asphalt-gi
    name: 柏油路楼影与大平面阴影区
    description: 步骤 17.2 重点验收机位：直视大面积平整柏油路楼影，检验彻底消除“一格黑一格白”SCGI 体素方块感
    target: [-10.0, 1.5, 14.0]
    yaw_deg: -40.0
    pitch_deg: 15.0
    radius: 22.0
  - id: city-aerial
    name: 344 m 商业街区全景鸟瞰
    description: 俯瞰整座 230 × 230 m 街区，适合观察流式分批进场、广域 6 级 SCGI 与城市级阴影覆盖
    target: [-0.05, 51.66, -0.03]
    yaw_deg: 0.0
    pitch_deg: 30.0
    radius: 420.0
acquisition:
  summary: 从 NVIDIA 官网下载 EmeraldSquare_v4_1.zip 解压至 assets/external/orca/EmeraldSquare_v4_1/，再执行仓内 fbx2gltf.py 四步一键转换产出标准 glTF 至 assets/scenes/outdoor/emerald_square_day/。
  commands:
    - label: 四步一键转换 FBX → glTF（需要 Blender + Pillow）
      cmd: "python ash_renderer/tools/fbx_to_gltf/fbx2gltf.py convert assets/external/orca/EmeraldSquare_v4_1/EmeraldSquare_Day.fbx assets/scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf"
    - label: 以流式加载启动 Emerald Square Day
      cmd: "cargo run -p ash_renderer --bin ash_renderer --release -- --scene scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf --scene-loader stream"
summary: 344.6 m 对角线的 NVIDIA ORCA 晴日现代商业街区（2,476 实例 / 220 材质 / 336 张 2K PNG），是 1.33 GiB 贴图流送、大世界 CSM/SCGI 与步骤 17 三段画质精修的头号户外主战场；功能与验证层全绿（GPU 5.34 ms / 0 VUID），3 项画质待优已立案至步骤 17。
updated_at: "2026-12-20"
---

# Emerald Square Day · 晴日现代商业街区

![Emerald Square Day 紧预算漫游主视图](_assets/cover.png)

## 场景特点

Emerald Square Day 来自 NVIDIA ORCA，是三个现役场景中**空间跨度最大、贴图显存压力最高、材质通道最完整**的户外现代城市主战场：

- **344.6 m 城市级真实尺度**：世界包围盒 **`[-115.12, -4.93, -115.11]` ～ `[115.02, 108.25, 115.06]`**（`230.1 × 113.2 × 230.2 m`），约为 Sponza 尺度的 **10 倍**。包含中心街心公园、地标尖顶钟楼、环绕商铺立面、公交车、行道树、商铺雨棚与宽阔的双黄线柏油路。
- **1.33 GiB 级贴图流送大户**：磁盘上共 `338` 个文件（`.gltf` + `.bin` + `336` 张高分辨率 PNG），总计 **`834.64 MiB`**；GPU 全量常驻时仅贴图就占约 **`1.33 GiB`**（`1,396,069,376 B`），单栋酒店立面 3 张 2K 12-mip 贴图就占 `13.34 MiB`。
- **220 份全通道材质组合**：经仓内四步流水线离线纠偏后，精准涵盖 `182` 份 `OPAQUE` 建筑与路面、`29` 份 `MASK` 镂空行道树叶与护栏、`9` 份 `BLEND` 玻璃咖啡厅大堂（无未支持扩展，全部接通标准 ORM 贴图）。
- **晴日强光 + 大面积平整楼影**：按户外对角线阈值（`≥ 150 m`）自动切至晴日强光（`55° / 135° / 100,000 lx`）与户外曝光（`key = 0.028`），高反差大平面最容易放大级联阴影精度不足、斜条纹与 GI 体素块感。

## 可以测试什么

| 测试维度 | 具体验证内容 | 对应开发步骤 |
|---|---|---|
| **步骤 17 光影缺陷专项精修（头号考场）** | ① 流式加载与微调阳光零闪烁（`17.1`）；② 柏油路楼影消除 0.5 m「一格黑一格白」SCGI 体素方块感与自相交黑格（`17.2`）；③ 大世界高精度 CSM 近级联拉远至 16～22 m、消灭人行道树影斜条纹与磨砂颗粒（`17.3`） | 步骤 17.1、17.2、17.3 |
| **大贴图渐进流送与动态置换** | 流式进场秒出骨架并消除整包加载 `3.93 s` 主线程冻结；1/4 贴图预算（`332.8 MiB`）立省 ~1 GiB 显存零白图；镜头飞越街区对角触发“以远换近”动态 Mip 升降级 | 步骤 14.3、16 |
| **户外光照、广域 GI 与玻璃混合** | 户外室外权重 `1.00`（正午 + 8° 黄金黄昏）与咖啡厅玻璃大堂室内权重 `0.00` 的切换；SCGI 6 级联 / 512 m 广域覆盖（覆盖率 `0.981`）；透明玻璃排序与不透明/镂空延迟合流 | 步骤 12.3、12.4、13.15 |
| **城市级交互工具与后续多天气** | 大尺度 2,476 实例远距灯标淡出防拥挤、按 `F` 平滑拉距聚焦大屋顶（`115 m`）；后续步骤 18 城市雾/雨天湿路 SSR 倒影/雨棚防穿雨、以及步骤 19.2 行道树冠逆光透绿（Foliage SSS） | 步骤 14.4、14.5、18.1、18.4、19.2 |

## 最新测试效果（截至 2026-12-18 · 步骤 15.8 / 15.11 + 步骤 17 勘查）

- **性能与显存（1600×900）**：
  - **Release（`15.8`）**：GPU 全帧 p50 **`5.336 ms`**（较 `15.5` 基线 `6.025 ms` 显著提速），CPU 主线程 p50 **`2.736 ms`**，全量稳态 VRAM **`2,226.5 MiB`**。
  - **Debug + Validation + SyncVal（`15.11`）**：完整挂载 `2,476` 实例、`323` 活跃贴图、`217` 材质槽，全程 **0 VUID / 0 SYNC / 0 ERROR**，正常退出码 0。
- **流式进场与 1/4 预算压测（`14.3`）**：
  - 流式骨架仅 **`9.57～12.24 ms`**，**`0.5 s`** 出首批建筑、**`1.5 s`** 全量 278 网格到位，热启全高清收敛 **`5.54 s`**（比整包加载 `12.93 s` 快 **2.3×**，彻底消灭 `3.93 s` 冻结），终态与整包逐字节一致（网格 `140.6 MB` / 贴图 `1,396.1 MB`）。
  - 贴图预算收紧至 1/4（`332.8 MiB`，立省约 **1.0 GiB** 显存）后 `0.35 s` 稳压至 **`332.6 MiB`**，**333/333 张贴图全部在场零白图**；镜头飞越街区对角触发 **`+19` 张新近景升高清 / `-17` 张新远景降尾 Mip**（稳在 `330.0 MiB`），静止 2 秒零抖动，放开预算 `1.59 s` 全复高清。
- **光照与广域 GI（`13.14` / `13.15` 六机位复核）**：
  - 晴天正午、8° 黄金黄昏、低角度路口、公园树荫与咖啡厅玻璃大堂 6 机位曝光、色调与室外权重（街面 `1.00` / 室内 `0.00`）全部达标；SCGI 自动适配 `0.5 m / 6 级 / 512 m`（活跃池 `33,401` 格，覆盖率 `0.981`）。
- **诚实记录的 3 项现存画质硬伤（已独立立案至步骤 17，待开工治理）**：
  1. **`17.1`（高 · 时域闪烁）**：流式进场贴图逐步升高清时反复触发 SCGI 全屏重采样，且微调太阳 `0.2°～2°` 会按比特位一刀切重置 16 帧历史并伴随 IBL 0.1 s 滞后重烘闪跳。
  2. **`17.2`（高 · 表面缓存方块感）**：静态柏油路等大面积楼影区能肉眼数出 `0.5 m`「一格黑一格白」体素格与孤立自相交死黑块。
  3. **`17.3`（高 · 阴影精度、斜条纹与磨砂噪点）**：CSM 最细近级联仅到约 `7.7 m` 导致前推跨级跳变扎眼；法线贴图微凹凸进入阴影偏置与接触阴影，叠加 PCSS 遮挡搜索漏斜率补偿与中档关闭双边去噪，在人行道树影和绿色雨棚边打出明显斜向条纹与磨砂颗粒。

### 实测截图归档

![Emerald Square Day 全街区 5.54 s 全高清终态](_assets/streaming-hd.png)

![Emerald Square Day 1/4 预算飞越对角动态以远换近换图](_assets/budget-swap.png)

![Emerald Square Day 流式进场 0.5 s 首批建筑刷出](_assets/streaming-early.png)

## 资产核对与离线转换流水线

- **落位路径**：`assets/scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf`（共 338 个文件：`.gltf` + `.bin` + 336 张 PNG，约 `834.64 MiB`）
- **结构口径**：`159` meshes / `278` primitives / `1,035` nodes / `2,476` instances / `220` materials（`182 OPAQUE` / `29 MASK` / `9 BLEND`）/ `metallicRoughnessTexture 220` / `occlusionTexture 0` / `extensionsUsed = []`
- **仓内四步一键转换（`ash_renderer/tools/fbx_to_gltf/fbx2gltf.py`）**：
  1. Blender 导出分离式 glTF 并解码 DDS → PNG；
  2. `fix_gltf_orm.py` 改接 220 份 ORM 贴图并清理 `KHR_materials_specular`；
  3. `tools/fix_gltf_alpha.py` 纠偏 18 份 alpha 语义；
  4. `fix_gltf_look.py` 丢弃 3 处占位图元并将 9 份玻璃材质设为 `BLEND`。
- **源包与 Git 排除**：源包 `assets/external/orca/EmeraldSquare_v4_1/EmeraldSquare_Day.fbx` 已由 `assets/external/.gitignore` 忽略；转换产物统一位于 `assets/scenes/` 并已写入 `.git/info/exclude`。
- **延伸参考**：[测试场景资产获取与处理](../../笔记/宿主与场景/测试场景资产获取与处理.md) ｜ [步骤 17：SCGI 与阴影渲染缺陷专项优化](../../开发步骤/17-SCGI与阴影渲染缺陷专项优化/README.md) ｜ [glTF 资产变更记录](../../开发步骤/待修复清单/glTF资产变更记录.md)
