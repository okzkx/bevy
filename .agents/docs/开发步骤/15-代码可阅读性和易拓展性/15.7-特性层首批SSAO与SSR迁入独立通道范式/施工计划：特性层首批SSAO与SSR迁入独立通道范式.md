# 施工计划：特性层首批（SSAO 与 SSR）迁入独立通道范式

本计划以依赖面最干净的两个屏幕空间特性包——屏幕空间反射（`reflection` / SSR）与屏幕空间环境光遮蔽（`ssao`）——作为首批实战试点，将它们迁入 `15.6` 定案的 URP 式 `RenderFeature` + `RenderPass` 范式并锁定为 `FeatureTier::Feature`（核心常驻、一般不可整包关闭卸载），借此实证：① 特性层可以清爽复用扩展层同一套通道范式；② 通过 `FrameBlackboard` 向基础延迟合成交接 `ao_set`（含关闭态 1×1 白图兜底）可做到管线布局恒定零额外开销；③ 主干帧循环与聚合容器能够大块减负且画质、耗时与显存零回退。本段不改动任何 SSAO/SSR 算法，也不触碰基础层紧耦合主干。

> 状态：**⬜ 已立案待开工（2026-12-18）** ｜ 所属步骤：[步骤 15 README](../README.md) ｜ 段入口：[15.7 README](README.md) ｜ 追加总纲：[扩展与特性独立渲染通道范式三段拆解](../施工计划：扩展与特性独立渲染通道范式三段拆解.md)

---

## 一、当前现状核实（2026-12-18 源码实查）

核对现役源码，确认 `reflection` 与 `ssao` 目前仍以手工点名方式贯穿主干 7 处中心文件：

1. **核心装配与生命周期硬点名（属实）**：`SsaoGpu` 与 `ReflectionGpu` 作为具名字段硬写在 `CoreRenderPacks`、`CORE_PACK_MANIFEST`、`CoreRenderPacksBorrow` 与 `CoreRenderPacksMut` 中（出处：`ash_renderer/src/render/frame/core_render_packs.rs` 第 55～56、75～76 行）。
2. **每帧备料、提交回执与整帧录制硬点名（属实）**：两包分别在 `FrameCoreInput`（`frame_input.rs`）、`FeatureLightingPrepared` / `run_feature_stage`（`ash_renderer/src/driver/render_loop/feature_stage.rs` 第 33～37、74 行）、`PreparedFeatures`（`stage_state.rs`）、`RenderFeatures`（`ash_renderer/src/render/frame/render_features.rs` 第 79～85 行）、`record_frame`（`ash_renderer/src/render/frame/record_frame.rs` 第 87、90 行）以及 `run_submit_stage`（`ash_renderer/src/driver/render_loop/submit_stage.rs` 第 125～126 行的逐包 `on_submitted`）中被逐一串联。
3. **两包实际交互面极窄，天然适配独立范式（属实）**：
   - **SSR** 只在主延迟合成写完 HDR 之后、透明前向之前执行，只读核心 HDR / G-buffer / Depth / Hi-Z 与通用绑定集，原地合成反射到 HDR，并在提交后翻一次时域历史奇偶槽，**不向外发布任何绑定集**；
   - **SSAO** 只在 G-buffer 转只读之后、主延迟合成之前执行，向外仅发布 1 个只读 `ao_set`（算法关闭时恒绑 1×1 白图兜底集保持合成管线布局恒定），提交后翻一次历史标志。

---

## 二、分任务施工方案（1:1 对应独立提交）

### `15.7.1` 屏幕空间反射（SSR）迁入特性 `RenderFeature`

1. **模块内实现 `ReflectionFeature` 与 `ReflectionPass`**：
   - 在 `ash_renderer/src/render/passes/reflection/` 保持既有四层结构与 700 行单文件红线，新增 `ReflectionFeature` 实现 `RenderFeature`：
     - `tier()` 固定返回 `FeatureTier::Feature`（核心常驻，不可整包关闭或卸载；用户仍可通过 `ReflectionSettings.enabled` 切换反射开关或画质档位）；
     - `create`、`resize_idle`、`reload_pipelines_idle` 收拢原 `ReflectionStage` / `ReflectionGpu` 生命周期与静态 `PIPELINES`/`SET_LAYOUTS` 声明；
     - `prepare` 读取 `ReflectionSettings` 与只读 `FrameBlackboard`（含相机、分辨率、显示模式、Hi-Z/光追信息），决定本帧是否向 `RenderPassEvent::AfterComposite` 推入 `ReflectionPass`；
     - `on_submitted` 自主翻转本槽时域历史奇偶状态。
2. **清理中心硬连线**：
   - 从 `CoreRenderPacks`、`FrameCoreInput`、`PreparedFeatures`、`RenderFeatures`、`feature_stage.rs`、`submit_stage.rs` 与 `record_frame.rs` 中移除 SSR 具名字段与手工点名调用，完全改由 `RenderFeatureHost` 统一调度。
   - 保持 `TimestampPoint` 计时打点与 `FrameTrace` 口径对齐，确保性能面板和远程 `perf_stats` 读数口径不变。

### `15.7.2` 环境光遮蔽（SSAO）迁入特性 `RenderFeature` 并打通黑板交接

1. **模块内实现 `SsaoFeature` 与 `SsaoPass`**：
   - 在 `ash_renderer/src/render/passes/ssao/` 实现 `SsaoFeature`（`FeatureTier::Feature`）与 `SsaoPass`（挂在 `RenderPassEvent::PreLighting`）：
     - `prepare` 读取 `SsaoSettings` 与只读帧上下文；无论内部算法开或关，**必向 `FrameBlackboard` 发布合法的 `ao_set`**（算法开启时发布当前槽滤波结果集并入队 `SsaoPass`，算法关闭时发布 1×1 白色兜底集且零入队）；
     - `on_submitted` 自主推进时域历史状态；
     - 缩窗重建、着色器热重载与退出析构全归统一托管器管理。
2. **基础延迟合成改为只读消费黑板 `ao_set` 并清理硬连线**：
   - 让基础层 `Lighting` 延迟合成录制从 `FrameBlackboard` 读取 `ao_set`（移除 `RenderFeatures.ssao` 与 `SsaoFeatureDraw` 专用字段）；
   - 同步从 `CoreRenderPacks`、`FrameCoreInput`、`PreparedFeatures`、`feature_stage.rs`、`submit_stage.rs` 与 `record_frame.rs` 清理 SSAO 硬连线代码。
3. **补齐单元测试**：验证 `SsaoFeature` 在内部关闭态下仍交出有效白图兜底集、`ReflectionFeature` / `SsaoFeature` 均受 `FeatureTier::Feature` 护栏保护拒绝整包卸载或关闭。

### `15.7.3` 首批特性迁入回归验收与性能显存核验

1. **双场景画质与开关对照**：
   - 在 **Sponza** 与 **Emerald Square** 实机截取默认成图、单独开关 SSAO、单独开关 SSR、窗口缩放后以及着色器热重载后的 LDR 画面，与迁移前基线对照确认零视觉差异。
2. **性能、显存与接口全量核验**：
   - 对照 Release 下 GPU 分段耗时（SSAO、SSR 与整帧中位数）、CPU 备料耗时与 VRAM 占用，确认零回退；
   - 核验 `ash_renderer/layout_contract`（管线总数与描述符集总数与迁移前完全一致）、全量 106/106 BRP 接口兼容、全仓 `cargo test`、`cargo clippy --all-targets -- -D warnings` 0 告警以及 Vulkan 验证层 + 同步验证 0 报错。

---

## 三、验收标准草案（判定线）

1. **主干去硬连线落到实处**：`CoreRenderPacks`、`RenderFeatures`、`PreparedFeatures`、`feature_stage.rs`、`submit_stage.rs`、`record_frame.rs` 中不再硬编码 `ssao` 与 `reflection` 的具名字段和专属录制/回执代码。
2. **特性常驻与黑板兜底双保险**：托管器层面拒绝卸载或整包关闭 SSAO/SSR；通过 `SsaoSettings` 关掉 SSAO 算法时，黑板仍稳定交出 1×1 白图集，延迟合成管线零 VUID、零画面异常。
3. **画质与性能零回退**：Sponza 与 Emerald Square 迁移前后默认画质及开关表现一致，GPU/CPU 耗时与显存无回退。
4. **全套门禁全绿**：单文件继续严守 ≤ 700 行红线，全仓单测、架构守卫、Clippy 0 告警、106/106 BRP、全量热重载与 Vulkan 验证层 + 同步验证全部 0 报错。

---

## 四、边界（本段明确不做）

- 不改 SSAO 或 SSR 的任何着色数学、采样策略或显存规格（SSR 进阶优化仍归外置 `#20`）。
- 本段不迁移 `Ibl`、`Shadow`、`Gi` 与 `Post`（留归 `15.8`）。
- 不改造任何基础层模块（`Visibility` / `GBuffer` / `Lighting` 合成主壳 / `Transparent` / `RayTracing` / `DebugShell`）。
- 不改 Bevy 上游源码，不破坏既有 106 个远程控制接口。
