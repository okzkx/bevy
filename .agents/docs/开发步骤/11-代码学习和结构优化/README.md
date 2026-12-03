# 步骤 11：代码学习和结构优化

对应[执行路线图](../学习目标实现步骤.md)。本 README 是步骤索引与材料目录；各段任务面板在段目录 README（开工时立），段施工计划随段立案入段目录。

**目的**：步骤 9、10 连续交付 SCGI 与屏幕空间效果之后，`ash_renderer` 里积下一批"同一个 `GpuBuffer` 类型装着不同更新策略"的结构债——读代码时无法从字段类型分辨"单份常驻"与"每帧 N 份"，也看不出写之前该等哪个 fence。本步在功能段之间做回填：不改渲染结果，只把物理份数这一层收成可辨识的类型，把索引与取句柄的工具收进类型里，让"看到类型就知道这块 buffer 有几份"成立。

**一句话说明**：本步把 `GpuBuffer` 按物理份数分成"每帧 N 份环"与"单份常驻"两类可辨识类型，调用点靠 `Deref` 零改动；本步不封装 descriptor set、不把写入协议与 fence 纪律编码进类型、不改渲染结果与 BRP 契约。

**当前状态：11.1 ✅ 收官（2026-12-03）**——判定线①～④、⑥、⑦全过；⑤运行对照未测（运行中的开发实例占住 `target/debug/ash_renderer.exe`，已记录施工前读数作对照），详见[段 README](11.1-GPUBuffer封装/README.md)与[判定线核销](11.1-GPUBuffer封装/11.1.3-判定线核销.md)。

## 施工顺序

| 段 | 文件夹 | 范围（即各段一句话说明的占位） | 状态 |
|---|---|---|---|
| 11.1 | [`11.1-GPUBuffer封装`](11.1-GPUBuffer封装/README.md) | 新增 `FrameRings`（`MAX_FRAMES_IN_FLIGHT` 份帧槽环）与 `ResidentBuffer`（单份常驻）两个类型，替换 39 处帧槽环字段与 11 处单份常驻字段，调用点靠 `Deref` 零改动；不封装 descriptor set、不表达写入协议与 fence 纪律、不改渲染结果 | ✅ 收官（2026-12-03；判定线⑤运行对照未测） |

## 判定线与验收口径

- 段级判定线草案见[11.1 段施工计划](11.1-GPUBuffer封装/施工计划：GPUBuffer封装.md) §4。
- 本步全部段的第一判定线是**零行为变化**：`cargo test -p ash_renderer --lib` 全过、`cargo clippy -p ash_renderer` 零新增 warning、帧循环与 BRP 读数不变。
- 通用口径沿用[路线图 §统一验收与性能口径](../学习目标实现步骤.md)：计数分开、条件固定、指标成组。

## 边界（步骤级）

- 不封装 `vk::DescriptorSet`：descriptor set 归 descriptor pool 所有、每帧一套、被多个 buffer 共享，任何单块 buffer 的类型都无权持有它（依据见 11.1 计划 §1）。
- 不把"谁写 / 写前是否等 fence"编码进类型——那是写入协议维度，41 处字段全部要改类型参数，收益低于成本；仍按三处判定法（声明类型 / 描述符绑定 / 写入调用点）读代码。
- 只分类"帧槽环"与"单份常驻表"两类；动态容器（如 `BlasRegistry::scratch_graveyard`）与一次性中间产物继续保持裸 `GpuBuffer`。
- 不引入新依赖、不改任何 WGSL、不改 UBO/记录布局、不改 BRP 方法名与参数语义。

## 材料

- [11.1 段施工计划：GPUBuffer 封装](11.1-GPUBuffer封装/施工计划：GPUBuffer封装.md)（2026-12-03 用户增补立案；判定点与 39+11 处替换清单，✅ 收官）。
- [11.1 段 README（任务面板）](11.1-GPUBuffer封装/README.md)、施工记录 [11.1.1 FrameRings](11.1-GPUBuffer封装/11.1.1-FrameRings.md) / [11.1.2 ResidentBuffer](11.1-GPUBuffer封装/11.1.2-ResidentBuffer.md) / [11.1.3 判定线核销](11.1-GPUBuffer封装/11.1.3-判定线核销.md)、[类型分类流程导读](11.1-GPUBuffer封装/11.1-类型分类流程导读.md)。
- [CPU 与 GPU 异步访问：三种存储与更新策略](../../笔记/资源更新与流送/CPU与GPU异步访问：三种存储与更新策略.md)：三种策略的定义、Vulkan 形态与"先看三处再自问四句"的定位法。
- [02 Volume 与 cell 格子系统](../../笔记/SCGI/02-Volume与cell格子系统.md)：SCGI 表结构形态与生命周期，`surface_cache.rs` 同时含单份与 N 份两种字段的实例。
