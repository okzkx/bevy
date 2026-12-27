---
schema: agy-steps/v1
kind: segment
id: "17.8"
step: 17
title: SCGI诊断探针调试视图与六维工程卫生收口
status: completed
status_label: 收官
summary: 修复静止冻结态下远程诊断探针恒报未就绪、调试视图空洞涂绿与 NaN 吞零、统计读数失真、150 帧跨边界体素静稳态冻结滞留与多余屏障/死字段，统一 4 路世界辐照度源并订正 15+ 处失真中文注释与源码地图，完成步骤 17 全部五段深度优化收口
updated_at: "2026-12-27"
research_docs:
  - title: SCGI 与 Unity URP 逐行对照审计与优化方案
    path: ../../../docs/审查与复盘/SCGI与Unity-URP逐行对照审计与优化方案.md
---

# 17.8 SCGI 诊断探针调试视图与六维工程卫生收口

> 状态：**✅ 收官**（2026-12-27 完成施工、Carbon 六维代码复审与 Opus 美术总监终审）｜ 上级：[步骤 17：SCGI 与阴影渲染缺陷专项优化](../README.md)

## 计划

本段作为步骤 17 追加五段的收官卫生与可观测性段，把前面逐行审计中检出的**全部诊断失效、调试视图误报、同步屏障细节缺口、无效全量重建、死字段重复代码与 15+ 处失真中文注释**彻底清账，确保开发者和外置编辑器拿到的每一项探针读数、调试画面和代码注释都 100% 忠实于现行源码；本段不改变主渲染画质算法，不新增 BRP 破坏性变更。

- **修复静态冻结态探针失效与调试视图误导**：保留最近一帧完整 GI 提交记录，让静止收敛冻结后的全局光照普查与估计探针继续可用；修正调试视图 4、5、7 把缓存空洞误画成健康鲜绿色的问题，给视图 10/13/14 加上非数值/无穷大醒目告警色，并把视图 13 升级为按全分辨率着色法线求值的活跃世界辐照度视图（与屏幕查表共享 4 路选源）。
- **修齐统计读数、同步屏障与行为单测**：清掉永远为零的僵尸计数器、拆清屏幕种子接受率分母、让低分探针直接返回物理还原的一阶方向分量并标明前后帧槽；确认跨帧常驻表清零屏障覆盖 `VERTEX_SHADER | FRAGMENT_SHADER`，并为命令参数校验与冻结态探针补齐行为单元测试。
- **清理冗余计算、死字段与 15+ 处失真中文注释**：让天空重烘哈希排除不影响环境贴图的太阳外观参数并解耦 DFG LUT 一次性烘焙、去掉烘焙链多余屏障、区分非自发光物体移动免误重建整张自发光表、补齐偶数体素分辨率校验并收口离屏请求缓冲死区；合并跨包重复 JSON 序列化、收紧 6 组 Push 结构体与未读 UBO 字段，逐条订正所有与现行代码矛盾的中文注释并全量刷新 SCGI 源码地图。
- **明确不碰什么**：不再改动 `17.4`～`17.7` 已验收定型的光照与滤波画质公式，不破坏任何既有 116 个 BRP 方法签名，不改 Bevy 上游源码。

## 结果

本段全部 3 项计划任务与 1 轮审查/实机收口修复已完整落地，通过全仓 11 个自研包单元测试、`clippy --all-targets --no-deps -- -D warnings` 零告警、全套 `ALL_PIPELINES`/`ALL_SETS`/`ALL_LAYOUT_GATES`/700 行架构守卫、独立 `Gemini Carbon (High)` 六维代码复审（**通过**）以及 `Claude Opus 5.5` 跨 3 场景 19 图终审（**通过**）：

- **冻结态探针与调试视图 100% 可信**：新增 `SurfaceCacheTable::last_full_gi` 与 `active_gi_frame()` 冻结保活机制；实机 Sponza 静止冻结后 `gi_census`（`8/8 consistent & in_voxel, dangling=0`）、`gi_estimate_probe`（含 `active_irradiance_source` 与全分辨率着色法线求值 `evaluated_shading`）、`scgi_low_probe`（含物理还原 `l1_decoded` 与 `current_hist`/`prev_hist` 标识）全部返回真实物理数据且零 `not_ready`。调试视图 4/5/7 空洞暗底显示，视图 10/13/14 先测 `NaN`/`Inf` 告警再裁负，视图 13 经 20B `PushView.irradiance_source` 与 `screen_gather` 共享 4 路选源（含 `Low` 档直读最新估计），视图 15 补齐 `display_to_linear`。
- **消除假重烘、误重建与死字段，实机三场景 9/9 稳态冻结 `0.000 ms`**：`bake_plan.rs` 排除 `sun_gain`/`sun_radius`（实机 `sky_set` 调整太阳盘零 IBL 重烘、GI 保持冻结）并解耦 DFG LUT 与 `ibl_enabled`；`bake_draw.rs` 去除 `sh_check` 多余屏障；`scheduler.rs` 在 IBL 开启时屏蔽无效 `ambient_color`；`InstanceLedger::emissive_scene_clean_for` 区分材质自发光，非自发光物体移动零自发光表重建并如实记账 `GiEmissiveBuildStat::full_frames`；补齐偶数 `res` 校验、`GI_BOUNCE_REQUEST_CAPACITY = 1024`、`light_upload_scratch` 免 16 KiB 栈清零、`EVICT_AGE`/`UPDATE_MAX` 常量统一、6 组 Push 精简（`PushSpatialFilter` 12B / `PushTemporalFilter` 16B / `PushDenoise` 12B / `PushScreenGather` 20B / `PushScreenTemporal` 16B / `PushEmissivePlan` 4B）、跨包复用 `gi_port::settings_json`（`render_settings_get.gi == gi_stats.settings` 逐键一致）与 `flush_adapted_config` 去重；同步修复实机暴露的 `gate.rs` 150 帧静稳态冻结兜底（`FORCE_FREEZE_MIN_CONVERGED_RATIO = 0.50`），实机三场景 9/9 机位全部稳跑 **240 FPS** 且稳态冻结 **`gi_ms = 0.000 ms`**，Release 与 Debug 均 **116 BRP / 0 ERROR / 0 VUID**。
- **15+ 处失真中文注释与 SCGI 源码地图全量刷新**：逐条订正 `cell.wgsl`、`bounce.wgsl`、`scrolling.wgsl`、`spatial_filter.wgsl`、`temporal_filter.wgsl`、`exposure.wgsl`、`gate.rs`、`volume.rs`、`color_scope.rs`、`bake_draw.rs`、`frame_draw.rs` 失真与历史叙事注释，并全量更新 [SCGI README](../../../docs/笔记/SCGI/README.md) 对应多 crate 源码与着色器目录树。

## 任务与记录

| 编号 | 打算做什么 | 结果 |
|---|---|---|
| 17.8.1 | 修复 `Frozen` 态探针恒报 `not_ready`，修复调试视图 4/5/7 空洞涂绿、视图 10 `NaN` 吞零并补滤波后世界辐照度视图 | 已落地 `last_full_gi` 冻结保活与 17 路调试视图修复（空洞暗底、`NaN`/`Inf` 显式告警、视图 13 全分辨率着色法线世界辐照度、视图 15 线性化与像素坐标 clamp），提交 `eb2d4559a` |
| 17.8.2 | 修复 `gi_stats`/`scgi_low_probe`/`gi_estimate_probe`/`gi_census` 五处读数失真，补全跨帧 WAR 屏障与 `commands.rs`/冻结态单测 | 已移除恒零僵尸计数并拆分屏幕播种 `counters[4]`、补 `l1_decoded` 与 `current_hist`/`prev_hist`、对齐 `update_count >= 1` 粗级回退与 `evaluated_shading`、改 Chebyshev 半体素界，并补齐 `commands.rs` 与 `targets_tests.rs` 契约单测，提交 `f40d07e9e` |
| 17.8.3 | 排除 `bake_plan` 假重烘与非自发光误重建、补偶数 `res` 校验与缓冲收口、清理死字段/重复 JSON 并订正 15+ 处失真中文注释与源码地图 | 已完成 IBL 哈希排除与 DFG 解耦、`ambient_color` 屏蔽、材质感知 `emissive_scene_clean_for`、偶数 `res` 校验、`1024` 离屏缓冲收口、`light_upload_scratch`、5 组 Push 精简、`gi_port::settings_json` 复用及全仓 15+ 处中文注释与 SCGI 源码地图同步，提交 `738d5de2f` |
| 收口修复 | 修复 Carbon 六维代码审查 P2/P3 与实机 150 帧静稳态冻结滞留 | 统一视图 13（20B `PushView`）与 `estimate_probe` 4 路世界辐照度源（`Low` 档实机验证清晰）、收紧 `PushEmissivePlan` 为 4B、去 `sh_check` 多余屏障与过期辅助、补 `gate.rs` 150 帧 `>=0.50` 兜底冻结（三场景 9/9 `0.000 ms`），Carbon 复审与 Opus 19 图终审双双通过，提交 `8d5148019` |

## 详细材料

- **本段施工计划**：[施工计划：SCGI 诊断探针调试视图与六维工程卫生收口](施工计划：SCGI诊断探针调试视图与六维工程卫生收口.md)
- **追加五段总纲**：[施工计划：SCGI 对照 Unity URP 深度优化五段拆解](../施工计划：SCGI对照Unity-URP深度优化五段拆解.md)
- **逐行审计依据**：[SCGI 与 Unity URP 逐行对照审计与优化方案](../../../docs/审查与复盘/SCGI与Unity-URP逐行对照审计与优化方案.md)
