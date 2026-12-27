# 施工计划：SCGI 诊断探针调试视图与六维工程卫生收口

本计划作为步骤 17 SCGI 深度优化五段的收官段，集中清扫逐行对照审计发现的诊断失效、调试视图误报、跨帧同步屏障细节缺口、无效重烘/重建、死字段与跨包重复代码，以及 15+ 处与现行代码行为矛盾的失真中文注释与过时文档，实现“读数可信、调试不骗人、屏障零漏洞、代码最简、注释同真”的六维满格收官；本段不改动 `17.4`～`17.7` 已定型的渲染画质公式，不破坏 116 个既有 BRP 接口，不改 Bevy 上游源码。

> 状态：**⬜ 待开工（2026-12-27 已立案）** ｜ 所属步骤：[步骤 17 README](../README.md) ｜ 段入口：[17.8 README](README.md) ｜ 五段总纲：[SCGI 对照 Unity URP 深度优化五段拆解](../施工计划：SCGI对照Unity-URP深度优化五段拆解.md)

---

## 一、当前现状核实（2026-12-27 源码实查）

1. **`Frozen` 态清 `submitted_gi` 致稳态探针集体失效（属实）**：`gi_feature.rs:183-185` 每帧清空 `submitted_gi`，静止 48 帧切入 `Frozen` 后 `census.rs:101` 与 `estimate_probe.rs:251` 恒报 `"reason": "not_ready"`，`scgi_low_probe.parity` 为 `null`（出处：`stats.rs:529`）。
2. **调试视图 4/5/7 空洞误涂鲜绿、视图 10 吞 `NaN` 且边界越界读（属实）**：`debug.wgsl:154-167` 未拦截 `INVALID_PATCH`，空洞以 `rank=0 / age=0 / deviation=0` 画成健康绿色；`patch_view.wgsl:189` 用 `max(eval, 0)` 吞掉 `NaN`、`:86-90` 未 `clamp` 边界、`:213` 视图 15 漏 `display_to_linear`，且视图 4 与 13 重复、缺少滤波后世界辐照度视图。
3. **诊断统计 5 处失真 + 跨帧 WAR 屏障缺口 + 测试盲区（属实）**：`table_schema.rs:104-106` 与 `stats.rs:199-201` 的 `view_holes/view_deviation/view_covered` 恒为死 `0`；`seed.accept_rate` 分母混入 `bounce_alloc`；`scgi_low_probe` 未解码 L1 物理值且未标 `current/prev`；`gi_estimate_probe` 缺 `update_count>=1` 粗级回退与着色法线求值；`gi_census` 用欧氏半径 `<= voxel` 放行越界半格；`frame_draw.rs:80-89` 跨帧 WAR 屏障漏掉上一帧 `AfterPostLdr` 调试视图的 `VERTEX_SHADER | FRAGMENT_SHADER` 读；`commands.rs` 零单测且 `contract_tests.rs` 过度依赖源码子串匹配。
4. **无效重烘/重建、校验疏漏、死字段重复与 15+ 处失真注释（属实）**：`bake_plan.rs:220-258` 误把 `sun_gain`/`sun_radius` 纳入 `sky_non_sun_hash` 致假重烘 + 16 帧 GI 重置，`bake_draw.rs:206, 214` 多发两道无依赖屏障，`scheduler.rs:213` 在 IBL 开启时仍传无效 `ambient_color`；`instance_ledger.rs:217-239` 任意非自发光物体移动触发全量自发光重建；`volume.rs:88` 未拦奇 `res`；`bounce_requests` 分配/派发 `4096` 却在 shader 硬截断 `1024`；`table.rs:514` 每帧栈清零 16 KiB；`uniforms.rs:219` 硬写 `update_max: 32` 与 `48` 冲突且 `estimation.w` / `estimation_l.w` 零读取；`render_settings_snapshot.rs:34-93` 重复 60 行 `gi_json`；15+ 处核心公式/配置注释与 `.agents/docs/笔记/SCGI/README.md` 严重失实。

---

## 二、分任务施工方案（1:1 对应独立提交）

### `17.8.1` 修复 `Frozen` 态探针保活与调试视图失真

1. 在 `SurfaceCacheTable`（`table_schema.rs` / `table.rs` / `gi_feature.rs`）中增加 `last_full_gi: Option<SubmittedGiFrame>`（仅在关档/重建/卸载/重置时清空），`census.rs`、`stats.rs` 与 `estimate_probe.rs` 在冻结态读取 `last_full_gi` 与 `scgi.irradiance_image()` 并附 `"frozen": true`。
2. 修复 `debug.wgsl` 与 `patch_view.wgsl`：视图 4/5/7 入口对 `INVALID_PATCH` 统一返回暗底 `0.08`；视图 10 先判 `NaN`/`Inf` 标品红/纯绿告警色再裁负；复用统一平法线消除 `:86-90` 边界越界；将重复的视图 4 或 13 之一升级为滤波后世界辐照度（按全分辨率着色法线求值）视图；视图 15 补 `display_to_linear`。

### `17.8.2` 修复统计探针五处失真、补全跨帧 WAR 屏障与行为单测

1. 清理 `gi_stats.counters` 恒零死字段 `view_holes/view_deviation/view_covered`，拆开 `screen_seed_attempts` 修正 `seed.accept_rate`；`scgi_low_probe` 补充物理单位 `l1_decoded: { x, y, z }`、删冗余 `"l1"` 并按 `parity` 标明 `current_hist`/`prev_hist`；`gi_estimate_probe` 对齐 `update_count >= 1` 回退并输出 `active_irradiance_source` 与 `evaluated_shading`；`gi_census` 改用 Chebyshev 半体素界 `(warped - center).abs().max_element() <= voxel * 0.5 + 1e-4`。
2. 在 `frame_draw.rs:80-89` 的 `record_clear_counters` 首道跨帧 WAR 屏障 `src_stage` 并入 `VERTEX_SHADER | FRAGMENT_SHADER`。
3. 为 `gi/port/commands.rs` 补齐范围越界、开态改规格拒绝、预设覆盖与回退 `Custom` 的纯 World 行为单测；在 `contract_tests.rs` 补齐 `light_samples <= GI_LIGHT_SAMPLE_CAPACITY`、冻结态 `last_full_gi` 保活与调试视图空槽契约单测。

### `17.8.3` 消除无效重烘/重建、清理死字段与重复代码、同步 15+ 处失真中文注释与源码地图

1. `bake_plan.rs:220-221` 解构排除 `sun_gain: _, sun_radius: _` 并提取 `fnv1a_f32`、`bake_draw.rs:206, 214` 删除两道多余屏障、`scheduler.rs` 在 `ibl_enabled` 时屏蔽无效 `ambient_color`；`InstanceLedger` 区分变动槽是否含自发光材质避免非自发光移动触发整表自发光重建（同步修正 `GiEmissiveBuildStat` 语义）。
2. `volume.rs:88` 增加偶数 `res` 校验；`GI_BOUNCE_REQUEST_CAPACITY` 收口为 `1024` 消除 75% 死区；`table.rs:514` 消除 16 KiB 固定栈清零；`uniforms.rs:219` 改引 `UPDATE_MAX` / `EVICT_AGE` 常量；清理全部死字段（`PushScreenGather.normal_source`、`PushScreenTemporal.frame_index`、`PushDenoise.full_w/full_h`、`PushSpatialFilter.frame_index`、`GiUniforms.estimation.w`/`estimation_l.w`、`world_filter.rs` 恒真 `enabled`）；`patch_alloc.wgsl:299` 对称清零 `filtered_irradiance1[slot].l1x.w = 0.0`；`render_settings_snapshot.rs:34-93` 直接复用 `pub` 化后的 `gi::port::commands::settings_json`；`gi_feature.rs:161-177` 合并重复的 `pending_adapted_config` 回写。
3. 逐条订正审计报告 `[P3-2]` 列出的全部 15+ 处失真中文注释与历史叙事，并同步刷新 `.agents/docs/笔记/SCGI/README.md`，随后运行步骤 17 全仓 11 包终验回归（单测 / Clippy / 116 BRP / Release / 三场景实机验图）。

---

## 三、验收标准草案（判定线）

1. **稳态探针与调试视图 100% 可信**：静止 >2 秒进入 `Frozen` 后，BRP 调用 `gi_census` / `gi_estimate_probe` / `scgi_low_probe` 全部返回真实物理数据且无 `"not_ready"`；调试视图 4/5/7 空洞呈暗底、`NaN` 显式告警、新增滤波后世界辐照度视图正常显示。
2. **零无效开销与零屏障缺口**：调整太阳圆盘 `sun_gain`/`sun_radius` 零 IBL 重烘、零 GI 16 帧重置；移动普通非自发光物体零自发光表重建；跨帧 WAR 屏障覆盖 `AfterPostLdr` 读阶段。
3. **六维满格与步骤 17 总收官全绿**：15+ 处失真注释清零、跨包重复序列化消除、单文件 ≤ 700 行、全仓 11 包单测 + Clippy `-D warnings` + 116 BRP + Release + 三场景验图全绿。

---

## 四、边界（本段明确不做）

- 不改 `17.4`～`17.7` 已验收通过的光照、滤波与曝光画质算法。
- 不删除或改名任何既有 116 个 BRP 接口，不改 Bevy 上游源码。
