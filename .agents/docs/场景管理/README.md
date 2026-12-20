---
schema: agy-scenes/v1
kind: catalog
project: ash_renderer
title: ash_renderer 测试场景管理
subtitle: 现役三大测试场景档案、特点与可测能力矩阵、最新实测结果与渲染器控制台真源
updated_at: "2026-12-20"
assets_root: assets
default_scene: sponza
renderer:
  name: ash_renderer
  package: ash_renderer
  binary: ash_renderer
  scene_arg: "--scene"
  loader_arg: "--scene-loader"
  brp_env: ASH_BRP_PORT
  brp_ports:
    dev: 15702
    publish: 15710
  binaries:
    - id: publish
      label: 正式版（publish）
      path: publish/ash_renderer.exe
      port: 15710
    - id: release
      label: Release 构建
      path: target/release/ash_renderer.exe
      port: 15702
    - id: debug
      label: Debug 构建
      path: target/debug/ash_renderer.exe
      port: 15702
    - id: cargo-release
      label: Cargo Run（Release）
      command: cargo
      args: ["run", "-p", "ash_renderer", "--bin", "ash_renderer", "--release", "--"]
      port: 15702
    - id: cargo-debug
      label: Cargo Run（Debug）
      command: cargo
      args: ["run", "-p", "ash_renderer", "--bin", "ash_renderer", "--"]
      port: 15702
categories:
  - id: indoor
    label: 室内与半室外
  - id: outdoor
    label: 城市与户外大场景
  - id: material
    label: 材质与标定小场
  - id: nature
    label: 自然环境与氛围
  - id: water
    label: 水体测试场
---

# `ash_renderer` 测试场景管理

这里是 `ash_renderer` 的专用测试场景管理目录，作为**人工查阅与 Antigravity `agy-scenes` 可视化插件的唯一场景档案真源**（场景管理功能统一留在外置 `agy-scenes` 插件并通过启动参数与 BRP Remote 远程控制渲染器，渲染器本体不内置场景清单与管理界面）。

当前目录聚焦管理本机已落位、持续参与日常开发与回归验收的 **3 个现役主力测试场景**（`Sponza`、`Zero Day`、`Emerald Square Day`），覆盖从 **30 m 轻量古建半室外中庭**、**500 MB 7,159 图元密闭科幻机房** 到 **344 m 现代晴日商业街区** 三种互补尺度与光照形态。后续步骤（18～20）尚未落位的新场景不提前在目录里堆空壳文件夹，而统一登记在文末「后续阶段预留场景规划」中，待真实资产落地后再按规范入档。

> **资产存放红线**：所有外部 `.gltf` / `.glb` / `.bin` / 贴图与源压缩包一律存放在仓库根 `assets/`，并写入 `.git/info/exclude`（及 `assets/external/.gitignore`）彻底排除在 Git 之外；本目录只保存纯文本档案与轻量实测截图。完整下载与离线转换说明见 [测试场景资产获取与处理](../笔记/宿主与场景/测试场景资产获取与处理.md)；测试场景按五大分类收拢至 `assets/scenes/<分类>/<场景名>/`、渲染器纯底层远程卸载配合与 `agy-scenes` Remote 联调计划见 [步骤 16：场景管理](../开发步骤/16-场景管理/README.md)（现役三场景文件待 `16.1` 施工归位后再同步更新各档案 `asset_path`）。

## 当前三大测试场景横向总览

| 序号 | 场景 | 空间与资产规模 | 核心特点 | 重点测试什么 | 最新实测表现（步骤 15.8～15.12） | 档案入口 |
|---|---|---|---|---|---|---|
| 01 | **Sponza**<br>(`sponza`) | 30 × 12.4 × 18.3 m<br>103 图元 / 25 材质 / 69 贴图<br>`50.25 MiB`（71 文件） | 默认进场、体量最轻、秒开加载；露天中庭 + 两层阴凉石拱廊 + 垂挂彩旗 + 镂空绿植 | 日常管线秒验、热重载、半室外直射与间接反弹、MASK 镂空、Gizmo 与点选描边基线 | ✅ **全绿基线**：Release GPU p50 **`5.20～5.23 ms`**、CPU p50 `2.23～2.72 ms`、VRAM `632 MiB`；Debug 验证层 + 同步验证 **0 VUID / 0 SYNC**；流式骨架 `2.45 ms` | [01-sponza](01-sponza/README.md) |
| 02 | **Zero Day**<br>(`zero-day`) | 76.8 × 3.4 × 8.3 m 狭长走廊<br>7,159 图元 / 8,507 节点 / 166 材质 / 358 内嵌贴图<br>`476.90 MiB`（单 `.glb`） | 极高图元与实体密度（16,260 实体）、全密闭单层双面薄壳、密集自发光灯板与金属抛光表面 | 大规模分批流式进场、紧显存预算淘汰、室内防穿墙漏光与防蓝天倒灌、自发光 NEE、0.25 m 细体素 GI | ✅ **核心通过（2 项边界已知）**：Release GPU p50 **`4.36 ms`**、CPU p50 `2.07 ms`、VRAM `2,229 MiB`；流式骨架 **`72.0 ms`**、9.19 s 全收敛、1/4 预算零白图；Debug 验证层 **0 VUID / 0 SYNC**；已知 `F35` 地垫微法线 SSR 颗粒与 `F36` 0° 地平线细缝漏光 | [02-zero-day](02-zero-day/README.md) |
| 03 | **Emerald Square Day**<br>(`emerald-square-day`) | 230 × 113 × 230 m（对角线 344.6 m）<br>278 图元 / 2,476 实例 / 220 材质 / 336 张 PNG<br>`834.64 MiB`（338 文件） | 城市级大尺度户外街区、高分辨率 2K 贴图总量达 1.4 GiB、含 29 份镂空树叶与 9 份透明玻璃大堂 | 大世界 CSM 级联阴影、广域 SCGI（6 级 512 m）、Mipmap 紧预算以远换近置换、户外强日照与玻璃半透明 | ⚠️ **功能全绿 · 3 项画质专项待优（驱动步骤 17）**：Release GPU p50 **`5.34 ms`**、CPU p50 `2.74 ms`、VRAM `2,227 MiB`；热启全高清收敛 `5.54 s`（比整包快 2.3×）、1/4 预算省 1 GiB 显存零白图；Debug 验证层 **0 VUID / 0 SYNC**；待优项已立案至 `17.1`～`17.3` | [03-emerald-square-day](03-emerald-square-day/README.md) |

## 三场景日常配合使用策略

三个现役场景并非“重复堆资产”，而是按**验证效率、几何密度、空间尺度、光照物理形态**形成互补三角：

1. **改完代码先跑 `Sponza`（秒级回归基线）**：
   - 启动和加载几乎零等待（流式骨架 2.45 ms、着色器热缓存 15.3 ms、70 管线并行热重载 898 ms），第一时间抓着色器编译、管线布局契约、106 个 BRP 接口、Debug Vulkan Validation / SyncVal 报错和基本光影回退。
2. **测大规模数据流与密闭室内物理跑 `Zero Day`（体量与室内光影压测场）**：
   - 单文件 500 MB、7,159 个独立网格和 16,260 个 ECS 实体，能瞬间把传统串行加载卡死、也能把单层薄壳穿墙漏光、室外蓝天反射倒灌和自发光噪点暴露无遗；同时检验 1/4 预算淘汰、硬件 TLAS 点选与深层层级树性能。
3. **测户外大世界光影与 Mipmap 流送跑 `Emerald Square Day`（户外主战场）**：
   - 344 m 城市尺度与 336 张高清 PNG（1.33 GiB 解压贴图）直接把大世界 CSM 级联精度、广域 512 m SCGI 表面缓存、流式进场闪烁以及 1/4 预算下“飞到广场对角以远换近贴图置换”逼到真实极限，也是步骤 17（`17.1`～`17.3`）专项画质治理的头号考场。

## 目录规范与 `schema: agy-scenes/v1` 规则

本目录严格遵循 `agy-scenes` 插件规则，以便插件面板与自动化脚本共用同一套场景档案，同时保持 `ash_renderer` 渲染器本体只认纯文件路径、不内置场景管理：

1. **目录排布**：每个现役场景占用一个 `NN-<scene-id>/` 子目录，内含 `README.md` 与 `_assets/`（存放封面 `cover.png` 及多张实测对比图）。
2. **YAML Frontmatter 字段约定（`kind: scene`）**：
   - **身份与资产**：`schema: agy-scenes/v1`、`kind: scene`、`id`、`order`、`name`、`title`、`category`、`tier`、`status`、`status_label`、`default_loader`、`asset_path`、`asset_dir`、`source_path`（如有源包）、`exclude_pattern`、`cover`、`tags[]`、`related_steps[]`；
   - **结构化特点、可测能力与最新实测（面板「特点与实测」页直读）**：
     - `highlights[]`：`{ title, detail }` 提炼该场景的核心几何/材质/光照特征；
     - `test_capabilities[]`：`{ area, items[], steps[] }` 按渲染模块列出可以测试的具体验收项；
     - `latest_test`：记录最新验收的 `date`、`stage`、`verdict`（`pass` / `pass_with_issues` / `wip` / `untested`）、`verdict_label`、`summary`、`metrics[]`、`gallery[]`（多张实测图）及 `known_issues[]`（含严重度、编号、现象与归属步骤）；
   - **运行预设与获取命令**：`source_info`、`metrics`、`lighting`（`sun_azimuth_deg` / `sun_elevation_deg` / `sun_illuminance` / `exposure_key`）、`bookmarks[]`（经场景世界包围盒核实的真实轨道机位）与 `acquisition.commands[]`。
3. **本机状态探测与启动/切换机制**：
   - `agy-scenes` 面板会实时检查 `assets/<asset_path>` 与 `.git/info/exclude`，展示真实文件数与字节占用；
   - 点击**「以此场景打开渲染器」**按 `publish` → `Release` → `Debug` → `cargo run` 优先级传 `--scene <asset_path> --scene-loader <stream|legacy>` 启动，等待骨架就绪后自动通过 BRP 套用该场景默认机位与光照预设；
   - 点击**「切换到此场景」**：在步骤 `16.2`～`16.3` 落地后，优先探测运行中渲染器（BRP `:15702` / `:15710`）是否支持 `ash_renderer/unload_world` + `ash_renderer/load_world` 组合，由插件经 Remote 依次编排「卸载旧场景 → 加载目标路径 → 套用机位与光照预设」实现零重启切场；对旧版二进制自动执行托管平滑重启切场，并保留 `ash_renderer/load_world` 叠加加载与实时点击机位书签跳转。

## 新场景入档清单

后续新增任何测试场景时，统一按以下四步操作，禁止只建空目录占位：

1. 将转换好的 `.gltf` / `.glb` 资产按分类落位至 `assets/scenes/<分类>/<场景名>/`（对应 `indoor` / `outdoor` / `nature` / `material` / `water` 五大分类），并确认 `.git/info/exclude` 已配置 `assets/scenes/`；
2. 实机运行渲染器确认加载、光影与 Vulkan Validation + SyncVal **0 VUID / 0 SYNC**，采集封面图与代表性验收截图放入 `NN-<scene-id>/_assets/`；
3. 按 `schema: agy-scenes/v1` 创建 `NN-<scene-id>/README.md`，填齐场景特点、可测项目、最新实测数据、已核实机位与获取命令；
4. 更新本页「当前三大测试场景横向总览」表，`agy-scenes` 面板会自动监听刷新并展示新场景。

## 后续阶段预留场景规划（尚未落位，待对应步骤入档）

以下候选场景按步骤 16 定案的 `assets/scenes/<分类>/<场景名>/` 路径规范预留（现役三场景将在 `16.1` 施工时由旧路径同步归位至 `scenes/indoor/sponza/`、`scenes/indoor/zero_day/`、`scenes/outdoor/emerald_square_day/`），待实际拉取/转换并完成首次实机加载后再正式建立编号档案文件夹：

| 规划 ID | 名称与定位 | 归属步骤 | 计划资产路径（相对 `assets/`） | 当前状态 |
|---|---|---|---|---|
| `emerald-square-dusk` | NVIDIA ORCA Emerald Square Dusk（黄昏商业街区） | 步骤 17 / 18.2 | `scenes/outdoor/emerald_square_dusk/EmeraldSquare_Dusk.gltf` | 本机已有源包 `assets/external/orca/EmeraldSquare_v4_1/EmeraldSquare_Dusk.fbx`，按需跑四步转换即可转正 |
| `bistro` | Amazon Lumberyard Bistro（复杂室内外混合街景） | 步骤 17 / 18 | `scenes/outdoor/bistro/Exterior/BistroExterior.gltf` | 备选未拉取，用于室内外穿透与高密招牌/玻璃压力测试 |
| `poly-haven-pack` | Poly Haven 真 PBR 材质标定单品包 | 步骤 19 | `scenes/material/polyhaven/` | 备选按需拉取（可通过 `tools/fetch_polyhaven.py` 自动下载） |
| `s18-lab-forest-shelter` | 林地与遮蔽屋檐小实验场 | 步骤 18.1 / 18.4 | `scenes/nature/s18_lab_forest_shelter/scene.gltf` | 步骤 18 开工前选型（体积雾神光 + 淋雨遮蔽） |
| `s18-lab-sky-horizon` | 360° 开阔平地天空观察台 | 步骤 18.2 / 18.3 | `scenes/nature/s18_lab_sky_horizon/scene.gltf` | 步骤 18 开工前选型（日夜星月 + 体积云） |
| `s18-nature-valley` | 大自然山谷与远山森林大场景 | 步骤 18.5 | `scenes/nature/s18_nature_valley/scene.gltf` | 步骤 18 开工前选型（多天气自然环境综合主战场） |
| `s19-surface-lab` | 次世代表面大小双层材质展台（树叶/皮肤/绒毛/头发） | 步骤 19 | `scenes/material/s19_surface_lab/scene.gltf` | 步骤 19 开工前选型 |
| `s20-water-suite` | 湖泊 / 河流 / 大海双层水体测试套件 | 步骤 20 | `scenes/water/s20_lake_lab/` ～ `scenes/water/s20_ocean_open/` | 步骤 20 开工前选型 |
