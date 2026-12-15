# 施工计划：程序化天空与 IBL 环境光照重构

> 所属步骤：[步骤 13：全项目分模块重构](../README.md) ｜ 段入口：[13.5 README](README.md) ｜ 总纲：[施工计划：全项目分模块重构总纲](../施工计划：全项目分模块重构总纲.md)
> 状态：⬜ 已立案（2026-12-15，纯文档，零代码改动）

**一句话说明**：本计划规划把全仓最大的单体巨石 `passes/ibl/environment.rs`（1,452 行）完整解剖为标准四层自治模块 + `IblStage`/`IblGpu`，借助结构体字段 Drop 顺序在编译期根除全仓唯一核心生产 `panic!`（`L1219`）与 `Option<ComputePipeline>`，同步闭合构造泄漏、改为 `on_submitted` 发布、合并 6 次 cubemap 回读为单次并守卫首帧前 `UNDEFINED` VUID，同时重构轻量 `passes/sky/` 建立 `SKY_PARAM_RANGES` 真源、原子校验与修复 `trace_outcome` 颠倒，并清理 10 个天空/IBL 着色器；本段不改动任何大气散射、SH-L2 与 GGX 烘焙数学。

---

## 1. 覆盖范围与现役问题实证

覆盖目标：`src/render/passes/sky/`（2）、`src/render/passes/ibl/`（4）、10 个天空/IBL `.wgsl`、`driver/vulkan_lifecycle.rs:261` 初始化接线（实证见[全量源码诊断报告 §3.5](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)）。

### 1.1 `passes/ibl/` 现役问题
- **1,452 行巨石文件与生产 `panic!`**：`ibl/environment.rs` 将布局、目标纹理、5 条 compute 管线、烘焙录制、6 次回读与手写 `Drop` 全塞在一个文件，为了手控析构顺序把管线包在 `Option<ComputePipeline>` 里，致使 `L1219` 出现真实生产 `panic!`；同时缺少 `IblStage`/`IblGpu`，导致 `ibl_env` 错挂在 `SceneInput` 中且 `vulkan_lifecycle.rs:261` `init_chain!` 顺序错位。
- **半建句柄泄漏**：`new()`（`L514-761`）逐步创建多个 ImageView/Sampler/DescriptorSet，任一中途 `?` 返回直接泄漏已建句柄。
- **状态发布与哈希隐患**：`initialized`/`dfg_baked`/`captured_hash` 在 `prepare()` 录制前就提前标记完成（提交失败会留下假就绪）；`sky_hash` 手工逐字段拼哈希，未来 `SkySettings` 加字段时极易静音漏算；`L913` 存在多余同步屏障。
- **回读低效与首帧前 VUID**：`readback_cube` 对 6 个面分别发起 **6 次独立 `OneShotReadback` 提交 + 6 次 GPU wait**；`readback_dfg` 重复造轮子未复用 `readback_image_region`；若在首帧执行前调用 `ibl_census`，会从 `UNDEFINED` 布局直接转 `TRANSFER_SRC` 触发 Validation Error。
- **端口缺陷**：`apply_ibl_settings` 非原子（校验中段失败留下半改态）；`ibl_port.rs:341` 均值计算在存在 NaN 样本时分母未扣除 NaN 个数导致统计失真；`:299` 硬编码 `128` 像素尺寸；`:222` 注释错写“64 float”（实际 256 float）；`ibl/mod.rs:59-67` `trace_outcome` 条件反转。

### 1.2 `passes/sky/` 与 10 个 `.wgsl` 现役问题
- **`passes/sky/`**：缺少 `SKY_PARAM_RANGES` 唯一参数真源（UI 与 BRP 各写一套范围）；设置接口非原子且 `set_rgb` 逻辑重复；`sky_stats` 漏回显 `uniform_*`；`sky/mod.rs:65-73` `trace_outcome` 与真实状态因果颠倒。
- **10 个 `.wgsl`**：`sky.wgsl:157-166` 存在永远不可达的 `above_horizon == false` 死分支；`brdf_lut.wgsl:22` `dims` 硬编码/取法瑕疵；10 个 WGSL 中散布步骤号与过时注释。

---

## 2. 目标模块与目录结构

- `src/render/passes/ibl/`（标准四层）：
  - `mod.rs`（名片 + 窄门面，稳定保留 `IBL_SET_DESC` 对外契约，移除 `13.1` 下沉后不再需要的 `half_to_f32`/`octahedral` 旧过渡代码）
  - `ibl_gpu.rs`（`IblStage` + `IblGpu`：结构体字段严格按 **先 `pipelines: IblPipelines`（非 `Option`）→ 再 `targets: IblTargets`** 声明，Rust 默认 Drop 序编译期保证先毁管线再毁布局/目标，彻底免除 `Option`、`L1219 panic!` 与手写 `Drop`！含 `prepare`/`on_submitted`）
  - `config/{settings,bake_plan}.rs`（`IblSettings`、`IBL_PARAM_RANGES`、穷尽解构 `let SkySettings { .. } = sky` 的 `sky_hash`）
  - `resources/{layouts,targets,readback}.rs`（RAII 子结构保证 `new()` 半建零泄漏；单次 6-layer cubemap 回读；`readback_dfg` 复用 `one_shot_readback::readback_image_region`）
  - `passes/{pipelines,bake_draw}.rs`（5 条 compute 管线 + 录制入口，去 `L913` 冗余屏障）
  - `port/{commands,stats,census}.rs`（原子 `apply_ibl_settings`、强类型结构 + `PortError`、首帧前 `initialized` 守卫、修复 NaN 均值分母与硬编码 `128`）
- `src/render/passes/sky/`（轻量模块，依 `§2.1` 精简）：
  - `mod.rs`（名片 + 修正后的 `trace_outcome`）
  - `config/settings.rs`（`SkySettings` + `SKY_PARAM_RANGES` 唯一真源）
  - `port.rs`（原子 `apply_sky_settings`、去重 `set_rgb`、`sky_stats` 补全 `uniform_*`）

---

## 3. 分任务施工拆解

### `13.5.1` 解剖 1,452 行 `ibl/environment.rs` 为四层骨架 + `IblStage`/`IblGpu`
1. 拆分 `environment.rs` 为 `config/{settings,bake_plan}.rs`、`resources/{layouts,targets,readback}.rs`、`passes/{pipelines,bake_draw}.rs`、`port/{commands,stats,census}.rs` 与 `ibl_gpu.rs`，每个文件控制在 `< 450` 行。
2. `IblTargets`/`IblLayouts`/`IblPipelines` 全部采用独立 RAII 子类型（每个 Vulkan 句柄被包裹后自动 Drop），彻底闭合 `L514-761` 半建泄漏；在 `IblGpu` 中将非 `Option` 的 `pipelines` 声明在 `targets` 与 `layouts` 之前，利用 Rust 确定性字段 Drop 顺序在编译期消除 `Option<ComputePipeline>`、`L1219 panic!` 与手写 `Drop`。
3. 把 `ibl_env` 从 `SceneInput` 移出，改为独立 `IblStage`/`IblGpu` 接入 `vulkan_lifecycle.rs:261` 的 `init_chain!` 正确阶段与 `RenderFeatures`。

### `13.5.2` 修复 IBL 状态发布、回读、同步与端口缺陷
1. 将 `initialized`/`dfg_baked`/`captured_hash` 更新从 `prepare()` 迁至 `IblGpu::on_submitted()`，由帧提交后回调统一发布。
2. `sky_hash` 改写为穷尽解构 `let SkySettings { field1, field2, .. } = sky`（不含 `..` 省略符），任何未来字段新增在编译期强制进入哈希计算。
3. 删除 `L913` 冗余同步屏障（SyncVal 验证确认）。
4. 合并 `readback_cube` 6 次提交为单次 `array_layer_count = 6` 的 `OneShotReadback` 拷贝；`readback_dfg` 直接调用 `one_shot_readback::readback_image_region`。
5. 在 `ibl_census` 入口守卫 `if !ibl.is_initialized()` 返回明确的 `PortError::NotReady`（或零态安全快照），消除首帧前 `UNDEFINED` 布局 VUID；`apply_ibl_settings` 改先全量校验再提交的原子写；修复 `ibl_port.rs:341` NaN 均值分母、`:299` 硬编码 `128` 改读实际纹理维度、订正 `:222` `64→256 float` 注释。

### `13.5.3` 重构轻量模块 `passes/sky/` 并修正 `sky`/`ibl` `trace_outcome`
1. 抽出 `passes/sky/config/settings.rs`，定义 `SKY_PARAM_RANGES` 供 `sky::port` 与后续 `13.10` `overlay/pages/sky.rs` 共享。
2. 抽出 `passes/sky/port.rs`：实现原子 `apply_sky_settings`、提取通用 `set_rgb` 辅助消除重复代码、在 `sky_stats` 补全 `uniform_*` 回显字段。
3. 修复 `sky/mod.rs:65-73` 与 `ibl/mod.rs:59-67` 因果颠倒的 `trace_outcome` 分支并补充单测。
4. 清理 `passes/ibl/` 中已于 `13.1` 下沉的 `half_to_f32`/`octahedral` 旧文件与过渡重导出（核对 `passes/gi` 全部改指 `render/core/math/octahedral`）。

### `13.5.4` 清理 10 个 Sky/IBL `.wgsl` 死代码与过时注释
1. 删除 `sky.wgsl:157-166` 不可达的 `above_horizon == false` 死分支。
2. 修正 `brdf_lut.wgsl:22` `dims` 获取方式（`textureDimensions`）。
3. 清理全部 10 个天空/IBL 着色器中的步骤号与过时注释。

---

## 4. 判定线草案

1. `passes/ibl/` 零 `panic!`、零 `Option<ComputePipeline>`、零 `environment.rs` 巨石，全目录每个文件 `< 450` 行。
2. `passes/ibl` 零残留 `octahedral`/`half_to_f32`，`passes/gi` 与 `passes/ibl` 静态依赖数为 **0**（完全消除横向耦合）。
3. 新增单测覆盖：`sky_hash` 穷尽字段敏感性、`apply_sky_settings`/`apply_ibl_settings` 原子回滚、`trace_outcome` 全部状态分支、IBL NaN 样本均值计算、首帧前 `ibl_census` 守卫。
4. 6-layer 单次 cubemap 回读与原输出数据逐像素一致；BRP `sky_set`/`sky_stats`/`ibl_set`/`ibl_stats`/`ibl_census` 回归全绿；天空昼夜仰角旋转画面与 `13.0` 基线无偏差。
5. Validation Layer + SyncVal 零 VUID，`cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿。

---

## 5. 边界（本段明确不做）

- 不改 `IBL_SET_DESC` 绑定结构与 `SH-L2` / `GlobalProbe 16 桶` / `GGX` 烘焙数学。
- 不改 `overlay/pages/sky.rs` 界面（留 `13.10` 对齐 `SKY_PARAM_RANGES`）。
- 不改 `FrameUniforms` 中天空字段布局（遵循总纲 D4）。

---

## 6. 待拍板点

- 无独立新拍板项；跟随 [总纲 D7](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认) 对 `sky`/`ibl` port 采用强类型 Rust 结构体输出。

---

## 7. 风险与回退

- **风险**：改变 `IblGpu` 在 `vulkan_lifecycle.rs` `init_chain!` 的初始化与 Drop 顺序时，若与 `LightingGpu` / `GiGpu` 共享 `IBL_SET_DESC` 的析构次序不一致，可能在退出时出现 Validation 警告。
- **应对**：显式检查 `vulkan_lifecycle.rs` 资源注册逆序销毁顺序（`GiGpu`/`LightingGpu` 先销毁，依赖的 `IblGpu` 后销毁），在退出路径用 Validation Layer 实测验证零泄漏与零销毁顺序 VUID。
- **回退**：IBL 四层拆分与 Sky 重构可分两笔独立提交，低风险可独立回退。

---

## 8. 参考材料

- [全量源码诊断报告 §3.5](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [AI 代码生成规范](../../../../rules/代码生成规范.md)
