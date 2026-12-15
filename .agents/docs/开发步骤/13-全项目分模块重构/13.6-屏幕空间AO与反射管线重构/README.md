# 13.6 屏幕空间 AO 与反射管线重构

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.6` 的任务面板与施工计划。

**一句话说明**：本段按四层自治标杆重构屏幕空间反射（`passes/reflection/` 8 文件 + `driver/prepare/reflection.rs` 179L + 3 `.wgsl`）与屏幕空间 AO（`passes/ssao/` 7 文件 + `driver/prepare/ssao.rs` + 3 `.wgsl`）：优先根治 `ReflectionTargets::ensure` 漏清历史纹理引发的 P0 永久 VRAM 泄漏与越界写、`ReflectionGpu::prepare` 收回 179 行 driver 逻辑并清零 3 处 `too_many_arguments`、`SsrFrameDraw` 零堆分配去冗余屏障、建 `SSR_PARAM_RANGES` 统一 UI/BRP 5 项漂移并修 `reflection_port` 越界 panic 与 `ssr.wgsl` 200 次冗余投影/天空 NaN；同步将 `ssao` 归组四层、瘦身 565 行 `ssao_targets.rs`、修两处 `ssao_port` 越界与未写读回、按 D2 修复 `ssao_upsample.wgsl` 双边视深公式错并落地 `ssao.wgsl` 位等价提速；本段不改 SSR 步进算法主体（不引入新算法/平面反射），也不改 SSAO 核采样模式。

**当前状态：⬜ 已立案（2026-12-15，纯文档未开工）**

## 前置闸门

- [ ] `13.1 公共底座` 已收官（依赖 `core/device/one_shot_image.rs` 与 `ColorTarget::new_storage_sampled`）。
- [ ] 已确认 [总纲 D2](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 关于 `ssao_upsample.wgsl` 双边深度公式修复的拍板结论。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.6.1 | 根治 `ReflectionTargets::ensure` P0 VRAM 泄漏并按四层重构 `passes/reflection/` | `passes/reflection/`(8) + `driver/prepare/reflection.rs`(179L) | `ensure()` 补 `history_color.clear()`/`history_depth.clear()` 及失败尺寸回滚；落地四层目录 + `SSR_PARAM_RANGES`（对齐 UI/BRP 5 项漂移）；`ReflectionGpu::prepare` 收回 179 行（清 3× `too_many_arguments`、删 `prepare_parts_mut()`、历史翻转迁 `on_submitted`）；`SsrFrameDraw` 栈数组零分配并删冗余 `barrier_compute`；复用 `13.1` `one_shot_image` 合并转布局+清零；修 `reflection_port.rs:186,228` `slot` 越界 panic 与 `reflection_histogram` 2D 4×4 采样+有限值过滤；删死 `device()` 与失真注释 | 待施工 |
| 13.6.2 | 优化与修复 3 个 SSR `.wgsl`（位等价省 200 次投影 + 天空防 NaN） | `ssr.wgsl`、`ssr_resolve.wgsl`、`reflection_composite.wgsl` | `ssr.wgsl` 删死 `albedo_tex`/`hit_uv` 并复用 `clip` 省每像素 200 次 `mat4×vec4`；`ssr_resolve.wgsl` 统一 LF 并复用 `surf_c`；`reflection_composite.wgsl` 将 `if (depth <= 1e-6) return base` 提至 L50 消天空 NaN 与 9-tap 空算 | 待施工 |
| 13.6.3 | 按四层重构 `passes/ssao/`、瘦身 `ssao_targets.rs` 并修 `ssao_port` 越界 | `passes/ssao/`(7) + `driver/prepare/ssao.rs` | 落地四层骨架；`ssao_targets.rs`（565L→`<280`L）复用 `ColorTarget::new_storage_sampled` 与 `13.1` `one_shot_image`；修 `ssao_port.rs:76,103,159,163` `slot` 越界 panic 与 `written == None` 读回垃圾；清死 `Resource` 与 `too_many_arguments` | 待施工 |
| 13.6.4 | （依 D2 独立提交）修复 `ssao_upsample.wgsl` 双边视深公式与 `ssao.wgsl` 等价提速 | `ssao.wgsl`、`ssao_upsample.wgsl`、`ssao_blur.wgsl` | `ssao_upsample.wgsl:29-37,63,79-83` 改用 `1.0 / dot(inv_view_proj_row3, vec4(ndc, 1.0))` 与天空 `w=0`（附 A/B 读图对照）；`ssao.wgsl:141-142` 12-tap 循环双 `mat4×vec4` 改单 dot 位等价提速并删死 `clip_w` | 待施工 |

## 判定线草案摘要

1. 连续 resize 10 次与切换 SSR `scale`（0.5 ↔ 1.0）后 VRAM 零持续增长、无历史纹理越界写，Validation Layer + SyncVal 零 VUID。
2. `reflection_port` 与 `ssao_port` 传入越界 `slot` 或未写入槽位均返回结构化 `PortError::InvalidParams`/`NotReady`，绝不 panic。
3. 实测 `gpu_ssr_ms` 与 `gpu_ssao_ms` 持平或低于 `13.0` 基线；`SSR_PARAM_RANGES` 与 `SSAO_PARAM_RANGES` 作为唯一真源就绪。
4. 若 D2 批准 `ssao_upsample.wgsl` 修复，须留同机位前景边缘 A/B 对比截图确认双边防渗边显著改善且无天空黑边伪影。

## 边界

- 不改动 SSR 光线步进主算法，不做平面反射或 SSGI（属外置拓展条目 19/20）。
- `ssao_upsample.wgsl` 深度公式修复严格独立成 commit（按 D2 决定是否合并），绝不混入纯结构重构提交。
- 不在本段修改 `overlay/pages/{ssao,reflection}.rs`（留 `13.10` 对齐 `SSR_PARAM_RANGES`）。

## 材料

- [施工计划：屏幕空间 AO 与反射管线重构](施工计划：屏幕空间AO与反射管线重构.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[画面功能视觉验证](../../../../rules/画面功能视觉验证.md)
