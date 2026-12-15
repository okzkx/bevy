# 12.4 阴影全量优化（任务面板）

> 2026-12-14 用户增补立案；**2026-12-15 开工（🚧 施工中，分支 `goal/12.4`，起点 `main@7e925cf02`）**。原 `12.4 全量整理重构优化` 顺延至 `12.5`。
> 施工依据：[施工计划：阴影全量优化](施工计划：阴影全量优化.md) ｜ 诊断底座：[全量诊断报告：阴影五大症状根因与逐文件审计](全量诊断报告：阴影五大症状根因与逐文件审计.md)。
> 本目录记录“实际做了什么”；计划文档只流转状态，不回写实现细节。

**一句话说明**：本段保留“GPU-Driven 级联方向光阴影”并全面重构为 **Shadow v2**，将现役阴影的细分 GPU 计时、四层模块骨架与显存/同步底座、稳定固定距级联与静态/远级联缓存分帧调度、真正无 FS + 面剔除 + 硬件 `depthClamp`/`depthBias` + 亚 texel 剔除 + 多级联 `MASK` 镂空光栅化、独立全屏 `ShadowMask`（硬件 `sampler_comparison` + 物理 PCSS + RPDB + 屏幕空间接触阴影 + 透明接影）以及四档质量画像与调试面板拆分为 `12.4.0`～`12.4.6` 七个阶段全量重写，系统根治 Emerald Square 下 8～9.5 ms 阴影深度重耗与隐藏全屏 PCSS 开销、旋转边缘爬行、Peter-Panning/Acne/F29 树冠突黑/F30 级联硬切与半影物理倒挂等顽疾，为 `12.5` 全仓整理与后续大世界实时渲染奠定高速稳定的方向光阴影底座；本段不主张 Virtual Shadow Maps（外置条目 7）、不主张点光/聚光局部阴影图集（待 D8 确认）、不做全管线 TAA/Motion Vectors、不新增 Rust 依赖、不改动 Bevy 上游 crate，也不破坏既有 3 个阴影 BRP 方法名契约。

**状态：🚧 施工中（2026-12-15 开工，分支 `goal/12.4`，起点 `main@7e925cf02`，D1～D8 全部采纳推荐方案）**——`12.3 SCGI 全量优化` 已并入 `main@55dd77524`，前置依赖已解除；正推进 `12.4.0`～`12.4.6` 七段全量重构。

## 任务与施工记录

| 任务 | 内容 | 状态 / 记录 |
|---|---|---|
| 12.4.0 | 基线取证、强制每帧更新开关与六段阴影 GPU 计时（`build` + `c0..c3` + `eval` 基线归因，固化双场景 release 读数及 F29/F30/爬行取证截图） | ✅ 完成（[12.4.0 基线报告](12.4.0-基线报告.md)；Emerald P1 `4.388 ms` / 广角 `5.315 ms` / 动态 `5.232 ms`（`c2+c3` 占 68.9%～77.7%）、Sponza `0.528 ms`，级联求和误差 `0.0000 ms`，动态旋转 `far` 浮动 `132～175 m` / `texel` 漂移 +28.8%，0 VUID） |
| 12.4.1 | 四层代码骨架重构、显存归位与 Vulkan 同步/特性底座重造（`passes/shadow/` 拆为 `config`/`resources`/`passes`/`port`、单文件 < 500 行；消 PCIe `marks` 与 15 MiB 闲置命令环；删 90 行 GI 死代码；修倒置屏障/`EARLY_FRAGMENT_TESTS`/跨帧单缓冲停顿；启用 `depthClamp`/`depthBiasClamp`；缓存 CPU `scene_world_aabb`） | ✅ 完成（[12.4.1 施工记录](12.4.1-骨架重构与显存同步底座.md)；17 文件全 `<500` 行/最大 337 行、`Storage` `-3.9 MiB` / `IndirectCommands` `-16.2 MiB`（净降 VRAM `12.2 MiB`）、静态 `rings_shadow_ms` `0.264→0.0067 ms` `-97.5%`、`depthClamp/depthBiasClamp/D16_LINEAR` 全启用、220 单测全绿 0 VUID） |
| 12.4.2 | 稳定级联拟合、独立单趟剔除组装与分级缓存调度引擎（固定 `shadow_distance` + 精确世界锚定 texel snapping 根治旋转爬行；紧光盒 + `depthClamp` 消 350 m 长管与缩距丢影；独立 `shadow_cull_build.wgsl` 解耦 `cull.wgsl` 并增亚 texel 小投射体剔除；静态零重绘跳过 + 运动期远级联外扩裕量与错帧轮转） | ✅ 完成（[12.4.2 施工记录](12.4.2-稳定级联独立剔除与缓存调度.md)；Emerald 静态 `gpu_shadow_ms` `4.388→0.0021 ms` `-99.95%`、动态 `gpu_shadow_ms` p95 `6.29→2.25 ms` / `gpu_total_ms` `16.62→10.05 ms`、60 步旋转 `far`/`texel_world` 严格零漂移、15° 日落 c0 深度精度 5× 提升且无缺影、220 单测全绿 0 VUID） |
| 12.4.3 | Depth-Only 光栅化管线加速与多级联 `MASK` 镂空修复（真正无 FS 不透明管线；复用 `MaterialRecord` `_pad` 标 `double_sided` 启用单面硬件面剔除；硬件斜率 `depthBias`；`MASK` 扩至 c0+c1 并改自动导数 mip 采样闭环 F29） | ✅ 完成（[12.4.3 施工记录](12.4.3-光栅化加速与多级联MASK修复.md)；真无 FS + 硬件 `BACK` 剔除 + `depthBias` 使 `force_update` 降 `-24.7%` 至 `3.502 ms`、c1 导数 mip MASK 降 `-55.2%` 且仅 `+0.006 ms` 增量、同机位零漏光且 F29 树影自然镂空、220 单测全绿 0 VUID） |
| 12.4.4 | 独立全屏 `ShadowMask`、硬件 PCF/PCSS、接触阴影与透明接影（`texture_depth_2d_array` + 硬件 `sampler_comparison`；拆独立 `ScreenShadow` Pass 输出 `R8_UNORM` 供合成直读；世界角半径物理 PCSS + 全遮挡早退 + RPDB + 蓝噪声抖动级间过渡与远距淡出闭环 F30；屏幕空间接触阴影；`transparent_forward` 轻量硬件 PCF 接影） | ✅ 完成（[12.4.4 施工记录](12.4.4-独立遮罩硬件PCSS与接触阴影.md)；5 层 `1536² D16_UNORM` 深度数组仅 `22.5 MiB`（`-29.5 MiB`）、`ScreenShadow` 仅 `0.349 ms`、静态合计 `0.352 ms`、`force_update` `2.785 ms`（`-36.5%`）、15° 日落 `D16` 无台阶、关档 `0.0005 ms`、220 单测全绿 0 VUID） |
| 12.4.5 | 四档质量画像、可视化调试视图、控制面与可选 RT 实验后端（标定 Low/Medium/High/Ultra 唯一真源；新增级联着色/纯遮罩/切片三调试视图；重写 egui 阴影页并平滑扩展 3 个 BRP 方法；视 D7 挂接可选实验性 RT 太阳阴影后端） | 🚧 施工中 |
| 12.4.6 | 全量压测、稳定性回归、文档同步与判定线核销（双场景四档 + 120 帧旋转平移 + 15° 日落 TOD release 矩阵；新增 `tools/shadow_test.py`；读图核销 F29/F30；补齐阴影技术笔记并移交 `12.5`） | 待施工 |

## 前置闸门

- **默认顺序**：`12.3 SCGI 全量优化` 已收官并入 `main@55dd77524`，前置依赖已解除；`12.5 全量整理重构优化` 排在本段收官之后。
- **2026-12-15 实机归因增补（Emerald Square FPS 偏低实证）**：`12.3` 收官后实机漫游实测（1600×900 / RTX 2060，GI 静止冻结 `0.003 ms`）整帧仍达 `16.97 ms`（≈ 58.9 FPS，`gpu_total = 14.57 ms`），移动叠加活跃 GI 跌至 ~50–55 FPS；其中 **`gpu_shadow_ms = 7.436 ms`（51.0% GPU，静止每帧重画 `3,443` 实例 = 主相机 `403` 实例的 8.5×，c2 `2048²` 924 + c3 `1024²` 1,858 占 80.8%）+ 合成端 PCSS 估算 `~2.5–3.0 ms`（`gpu_lighting_ms = 3.939 ms` 扣 SSR `0.939 ms`）≈ `~10 ms`（~68% GPU）**，详见[全量诊断报告 §1.3](全量诊断报告：阴影五大症状根因与逐文件审计.md#13-123-收官后实机漫游取证emerald-square-帧率偏低归因属实2026-12-15-实测)。
- **D1～D8 已拍板定案（2026-12-15 全部采纳推荐方案）**：D1 Shadow v2 彻底重构；D2 全静态跳过 + 动态远级联外扩裕量/错帧轮转（含 `force_update` 测试开关）；D3 单张 4 层 `texture_depth_2d_array` + 硬件 `sampler_comparison`（`D16_UNORM` 经 15° 低仰角实拍验证，若有台阶回退 `D32_SFLOAT`）；D4 复用 `MaterialRecord` `_pad` 传 `double_sided` 并对单面不透明启用硬件 `BACK` 剔除（实拍防漏光）；D5 `MASK` 扩至 c0+c1（Medium/High，Low=c0，Ultra=c0..c2）+ 自动导数 mip 采样闭环 F29；D6 拆出独立 `ScreenShadow` Pass 输出 `R8_UNORM` 遮罩 + 屏幕空间接触阴影 + 透明层轻量硬件 PCF 接影；D7 12.4.5 顺带提供可选实验性 RT 太阳阴影后端（复用 12.3.2 TLAS，默认关闭）；D8 聚焦方向光阴影，局部光阴影图集留后单独立项。
- **先量后改（12.4.0）**：在动手重构算法前，先补齐 `force_update` 开关与逐级联 GPU 计时，固化 Emerald Square 与 Sponza 的 release 基线数据与问题截图。

## 判定线（草案，10 条）

详见[施工计划 §4](施工计划：阴影全量优化.md#4-判定线草案10-条)：核心覆盖 ① Emerald Square Medium 静态 `gpu_shadow_depth_ms ≈ 0`、动态 `gpu_shadow_total_ms` p50 ≤ 2.5 ms（目标）/ ≤ 3.5 ms（判定线）、强制全量更新仍较基线显著下降（目标 ≥ 35%）、Sponza 动态 ≤ 1.5 ms；② 零 PCIe `marks`、释放闲置 15 MiB 显存、倒置屏障/`EARLY_FRAGMENT_TESTS`/跨帧单缓冲闭环、启用 `depthClamp`/`depthBiasClamp`/硬件比较采样器、零 VUID；③ 120 帧旋转平移 `texel_world` 恒定零爬行、太阳与动态物体零滞后；④ 无 Acne/Peter-Panning/15° 日落丢影、接触阴影接地自然；⑤ F29（c0→c1 镂空自然无 9 m 实心突变）与 F30（级联过渡与远距淡出无硬线、物理半影不倒挂）闭环；⑥ 透明物体正确接影、关档逐位回退；⑦ 四档单调分层与三次启动偏差 ≤ 0.25 ms；⑧ `passes/shadow/` 四层化单文件 < 500 行、与 `cull.wgsl` 解耦、90 行死代码清零、`scene_world_aabb` 静态零遍历；⑨ 3 个 BRP 方法向后兼容且 UI/BRP 同源、三调试视图可用；⑩ `check/test/clippy` 全绿、回归脚本通过、F29/F30 与技术笔记同步。

## 边界

- 不做 Virtual Shadow Maps（外置条目 7）、不做点光/聚光局部阴影图集（待 D8 确认）、不做半透明投射彩色阴影、不做全管线 TAA（外置条目 21）与动态 Motion Vectors（外置条目 22）、不做 glTF 离线/运行时网格简化 LOD 生成管线。
- 不新增 Rust crate 依赖、不修改 Bevy 上游 crate、不破坏既有 3 个阴影 BRP 方法名契约、不替代 `12.5` 对全仓其余模块的结构整理。

## 材料

- [施工计划：阴影全量优化](施工计划：阴影全量优化.md)（2026-12-14 立案；Shadow v2 七段规划 `12.4.0`～`12.4.6`、10 条判定线与 D1～D8）。
- [全量诊断报告：阴影五大症状根因与逐文件审计](全量诊断报告：阴影五大症状根因与逐文件审计.md)（15 个阴影专用文件 2,421 行 + 9 处耦合落点逐行审计与历史账归并）。
- 关联历史：[8.3 CSM 与 PCSS README](../../8-完整延迟渲染管线/8.3-CSM与PCSS级联阴影/README.md)、[10.4 阴影减负 README](../../10-表现与使用体验优化/10.4-阴影减负/README.md)、[待修复清单（F29/F30/F32）](../../待修复清单/待修复清单.md)、[外置拓展需求（条目 7 VSM）](../../外置拓展需求/外置拓展需求.md)。
