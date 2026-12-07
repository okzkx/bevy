# 11.9 ColorGrading 与 TOD 预配置（任务面板）

> 2026-12-07 立案，⬜ 未开工。施工依据：[施工计划：ColorGrading 与 TOD 预配置](施工计划：ColorGrading与TOD预配置.md)（2026-12-07 立案）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：给后处理链补一个显示域校色阶段（白平衡/对比/饱和/Lift-Gamma-Gain），并让"色温偏移 / 曝光偏移 EV / 对比（pivot 0.5）/ 饱和"这组参数由太阳仰角驱动的一套预配置关键帧自动切换，使日出、正午、日落任意方向光都能得到稳定好看的效果；配一个**独立的 ColorGrading 调色面板**（手动调色，可切自动模式，自动模式下可手调自动配置）；不主张真正的夜（仰角夹在地平线以上）、不改 ACES 曲线数学与曝光标定、不做全局图像自适应（自动白平衡仅温和有界），也不接管 9.11 的 SCGI 数值对齐。

**状态：⬜ 已立案（2026-12-07 用户增补；D1～D7 已按推荐拍板）**——未施工，判定线尚未开始，下表任务全为待办。（D7 = 独立 ColorGrading 调色面板，2026-12-07 用户追加）

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 11.9.1 | 新增 `ColorGradingSettings` 资源 + `ColorGradingParams` UBO；`present_tonemap.wgsl` 曲线后加校色（白平衡→对比→饱和→LGG，默认中性逐位一致）；BRP `color_grading_set/get` + 新建独立 ColorGrading 调色面板（手动调色） | 开工时建 `11.9.1-校色阶段与资源.md` |
| 11.9.2 | 复用 9.9 C 域 CbCr 测光做**有界慢速**自动白平衡 + 氛围门控（默认温和档/可关），不做 gray-world 全量中和；在面板自动模式区加自动白平衡开关与强度/限幅/氛围门控配置（自动模式下手调） | 开工时建 `11.9.2-自动白平衡.md` |
| 11.9.3 | 帧侧系统读太阳仰角，按关键帧（色温/EV/对比/饱和）`smoothstep` 插值；输出分流到校色与曝光倍率；BRP `tod_grade_set/get` + 面板关键帧表编辑器（自动模式下可编辑、切手动/自动） | 开工时建 `11.9.3-仰角预配置.md` |
| 11.9.4 | 三时刻（日出/正午/日落）视觉截图、A/B 校色、判定线核销与三处状态同步 | 开工时建 `11.9.4-判定线核销.md` |

## 前置闸门

- 与 11.4（`resident`/`layout` 搬家）、11.5（`Light` 合并）、11.6（改名）、11.7（分配绑定公共件）、11.8（GI 门控）**文件不重叠**，可独立开工；行号会随前述段漂移，一律按函数名/文件职责定位。
- 与 9.9 颜色校验面板是**读取关系**：本段复用其 C 域 CbCr 测光做自动白平衡，但**不改** `color_scope.wgsl` 的 bins 布局与 `ColorScopeSettings` 契约。
- 开工前先记基线：`present_tonemap` 现役输出（`frame_dump` 或截图）、`cargo test -p ash_renderer --lib` 通过数与测试名、clippy 告警数。
- 计划 §6 **D1～D7 已按推荐拍板**（D1 曲线后独立 UBO、D2 温和有界自动白平衡、D3 仰角单标量、D4 四元组关键帧表、D5 真 night 归另立、D6 EV 走曝光倍率、D7 独立调色面板 + 手动/自动切换）；开工实测只校准数值，不翻默认选择。
- 遵守《[鼠标操作与输入注入纪律](../../../../rules/鼠标操作与输入注入纪律.md)》：不声明"无人模式"就不注入真实输入，验证优先 `frame_dump` / BRP；对比截图走 `frame_dump` 或用户自行截图。

## 判定线

草案见[施工计划 §4](施工计划：ColorGrading与TOD预配置.md#4-判定线草案)，共 8 条；核心是"**默认中性逐位一致** + **校色方向正确** + **自动白平衡有界不抖且不抹平 TOD** + **TOD 预配置确定性** + **不破坏曝光标定与 9.9 面板** + **视觉验证读图通过**"。

> 注意：本段是步骤 11 的**运行期画面质量段**（与 11.8 运行期性能段并列），判定线不是其它结构段的"零行为变化"，而是"默认中性时逐位一致 + 校色可见方向正确 + TOD 确定性"。这是与步骤级"不改渲染结果"的**显式例外**（见路线图与步骤 README 边界）。

## 已核实事实（诊断与落点依据，2026-12-07）

- 泛白主因：IBL 环境光抹平暗部（同机位 IBL 关/开对比：暗部 p1 0.05→0.245、<0.1 像素 3.6%→0%）+ ACES 亮部去饱和（`RRT_SAT_FACTOR=0.96`/`ODT_SAT_FACTOR=0.93`）+ 全链无校色阶段；**不是过曝**（户外 `key=0.04` 是刻意标定）。
- 现役链（`shaders/post/present_tonemap.wgsl`）：`HDR → +Bloom → ×exposure_scale → 曲线 → apply_tonemap_strength → LDR → SMAA`；无白平衡/对比/饱和/LGG 阶段。
- 设置写模板：`BloomSettings`（`render/passes/post/bloom.rs`，`driver/mod.rs` `init_resource`）；参数 UBO 32B、每帧写点 `PostInput::write_slot_ubos`（`driver/render_loop/prepare/post.rs`）；present set2 `group2 b1` 现空闲。
- 自动白平衡测光可复用 9.9：`shaders/post/color_scope.wgsl` 已测 C 域 CbCr 色度，`overlay/tool_window/color_scope.rs` 是 egui 页。
- TOD 标量：`FrameLight.dir_to_light`（`driver/view/lighting.rs`，`light_tf.back()`）的 y 即仰角 sin；`SunOrbit`/BRP `sun_get` 可取绝对值。`MIN_SUN_ELEVATION=0.0`（到不了夜；真 night 已登记[外置拓展需求条目 24](../../外置拓展需求/外置拓展需求.md)）。
- 白平衡管"色"（通道相对增益）、曝光偏移 EV 管"亮"（`×2^EV`），二者正交（计划 §1.5）。

## 材料清单

- 计划：[施工计划：ColorGrading 与 TOD 预配置](施工计划：ColorGrading与TOD预配置.md)（2026-12-07 立案）。
- 规则正本：《[测试规范与方式](../../../../rules/测试规范与方式.md)》（三级侵入度：Remote 首选 → 打 Log 重编译 → 鼠标注入仅无人模式）、《[画面功能视觉验证](../../../../rules/画面功能视觉验证.md)》（实现大型画面功能后的截图与视觉验证）、《[鼠标操作与输入注入纪律](../../../../rules/鼠标操作与输入注入纪律.md)》。
- 相关上游：[9.9 ToneMapping 颜色校验面板](../../9-表面缓存全局光照/9.9-ToneMapping颜色校验面板/施工计划：ToneMapping颜色校验面板（9.9 追加）.md)（CbCr 测光与三域读数正本）、[8 完整延迟渲染管线](../../8-完整延迟渲染管线/README.md)（HDR/ToneMap/Bloom/SMAA 与 ACES 正本）、[11 代码学习和结构优化](../README.md)（本段所在步骤）。
