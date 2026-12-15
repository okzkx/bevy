# 13.0 基线冻结与契约加固

对应[步骤 13 README](../README.md)与[步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)。本目录为段 `13.0` 的任务面板与施工计划。

**一句话说明**：本段在 `12.4 阴影全量优化` 并回主干后冻结 `ash_renderer` 全仓代码、测试、93 项 BRP 方法契约与双场景（Sponza、Emerald Square）性能/显存/画质基线，同时把全仓宿主打包 UBO 与 GPU 记录纳入 `build.rs::HOST_LAYOUT_GATE` 并补齐 `render/registry/tests.rs` 的管线唯一性与反例契约单测，为后续 `13.1`～`13.11` 的每一段重构建立客观对照标尺与编译期安全网；本段只做基线采集、编译期守卫加固与单测补强，不改动任何渲染逻辑、着色器数学或运行时行为。

**当前状态：✅ 收官（2026-12-15，分支 `goal/13.0`）**

## 前置闸门

- [x] `12.4 阴影全量优化` 全段收官并合回主干（`f9bed7329c`）。
- [x] 总纲 `D1`～`D8` 按推荐方案全项拍板落定。

## 任务清单

| 编号 | 任务 | 范围 | 验收要点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.0.1 | 冻结全仓代码与静态卫生基线 | `ash_renderer/src/`、`shaders/`、`Cargo.toml` | 产出 `13.0` 基线快照：文件数/行数、单测总数、`#[allow]` 清单、生产逃生口清单、93 项 BRP 方法清单与接缝现状 | ✅ 已完成（[记录](13.0.1-全仓代码与静态卫生基线冻结.md)） |
| 13.0.2 | 冻结双场景运行期性能、显存与画质基线 | Sponza + Emerald Square（1600×900 release） | 记录整帧与各分段 GPU/CPU p50/p95、Vulkan 显存分配总量、默认机位与代表性 `RenderMode` 截图及验证层日志 | ✅ 已完成（[记录](13.0.2-双场景运行期性能显存画质基线冻结.md)） |
| 13.0.3 | 扩展 `build.rs::HOST_LAYOUT_GATE` 至全仓 UBO 与 GPU 记录 | `ash_renderer/build.rs`、`shaders/common/frame.wgsl` 等 | 34 项跨端结构体（13 SSBO + 8 UBO + 13 Push）全部纳入编译期 span 与字段偏移互证，并通过人工破坏偏移拦截验证 | ✅ 已完成（[记录](13.0.3-编译期HOST_LAYOUT_GATE全仓扩围.md)） |
| 13.0.4 | 加固 `render/registry/` 管线注册表与反例契约单测 | `src/render/registry/{mod,tests}.rs`、`binding/{pipeline_layout,shader_abi}.rs` | `ALL_PIPELINES`/`ALL_SETS` 唯一性、push 对齐/`<=128B`/入口非空/阶段不重复、FS `@location` 匹配与全套反例单测全绿 | ✅ 已完成（[记录](13.0.4-管线注册表与反例契约单测加固.md)） |

## 判定线草案摘要

1. 基线快照完整入档，数据均来自实测命令与 BRP 采集，零推算数字。
2. `build.rs::HOST_LAYOUT_GATE` 覆盖全仓所有宿主手工打包的 UBO 与 GPU 记录，任意字段偏移/总长漂移在编译期立即报错。
3. `render/registry/tests.rs` 覆盖全部正向与反例契约，`cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿。
4. 零运行时渲染逻辑、Shader 数学与 BRP 契约改动。

## 边界

- 不在本段修改任何 `render/passes/`、`driver/`、`scene/`、`overlay/`、`remote/` 的业务实现。
- 不在本段修改 `FrameUniforms` 字节布局（只将其当前 352B 布局纳入校验并订正 `frame.wgsl:1,4` 失真的 `336B` 注释或留待 `13.1` 同步订正）。
- 不新增 Rust crate 依赖，不改动 Bevy 上游 crate。

## 材料

- [基线快照：重构前全仓与双场景实测](基线快照：重构前全仓与双场景实测.md)
- 施工记录：[13.0.1](13.0.1-全仓代码与静态卫生基线冻结.md) ｜ [13.0.2](13.0.2-双场景运行期性能显存画质基线冻结.md) ｜ [13.0.3](13.0.3-编译期HOST_LAYOUT_GATE全仓扩围.md) ｜ [13.0.4](13.0.4-管线注册表与反例契约单测加固.md)
- [施工计划：基线冻结与契约加固](施工计划：基线冻结与契约加固.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [全量源码诊断报告](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- 规范：[AI 代码生成规范](../../../../rules/代码生成规范.md)、[测试规范与方式](../../../../rules/测试规范与方式.md)
