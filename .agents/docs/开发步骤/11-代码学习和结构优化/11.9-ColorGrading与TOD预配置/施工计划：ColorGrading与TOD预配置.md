# 施工计划：ColorGrading 与 TOD 预配置（11.9）

**状态：✅ 已收官（2026-12-09；11.9.1～11.9.4 全部完成，判定线 8 条全过，见 [11.9.4 核销](11.9.4-判定线核销.md)）**。任务面板见 [段 README](README.md)。

**一句话说明**：本段给后处理链补一个显示域校色阶段（白平衡/对比/饱和/Lift-Gamma-Gain），并让"色温偏移 / 曝光偏移 EV / 对比（pivot 0.5）/ 饱和"这组参数由太阳仰角驱动的一套预配置关键帧自动切换，使日出、正午、日落任意方向光都能得到稳定好看的效果；本段不主张真正的夜（当前太阳仰角夹在地平线以上）、不改 ACES 曲线数学与曝光标定、不做全局图像自适应（自动白平衡仅温和有界），也不接管 9.11 的 SCGI 数值对齐。

---

## 1. 背景与已核实事实

### 1.1 用户口径

用户发现当前街景默认效果"泛白/发灰、不好看"，追问"应该降低天空亮度吗，还是调整 Tonemapping，新增 Color Grading"。经诊断（§1.2）确认**不是过曝**，主因是环境光抹平暗部 + ACES 亮部去饱和 + 整条链路没有校色阶段把对比/饱和度加回来。用户据此要求新增（步骤 11 追加段 11.9）四项能力：

1. **Color Grading**：新增校色阶段（白平衡、对比、饱和、Lift-Gamma-Gain）。
2. **自动白平衡**：像自动曝光那样自动调整白平衡。
3. **按仰角变化的预配置**：随太阳仰角切换画质预设。
4. 预设参数含：**色温（K 偏移）/ 曝光偏移 EV / 对比（pivot 0.5）/ 饱和**。

并明确一条硬需求：**场景要支持 TOD，任何方向光都要做到好看的后处理效果**。

### 1.2 现状诊断（已核实）

- **不是过曝**：户外场景曝光中灰 `OUTDOOR_EXPOSURE_KEY = 0.04`（`scene/content/camera.rs`，室内默认 `0.01305`，注释说明户外大场景需这个量级），自动曝光工作正常，画面高光占比极低。
- **泛白来自 IBL 环境光**：同机位冻结手动曝光、只切 IBL 开关对比——IBL 关时暗部 p1≈0.05、3.6% 像素 <0.1；IBL 开时 p1≈0.245、**0% 像素 <0.1**、对比度（std）从 0.266 掉到 0.216。即环境光把整个暗端填平了。
- **天空偏亮**：`sky_intensity = 2.0`（刻意标定），天空近白。
- **ACES 亮部去饱和**：`RRT_SAT_FACTOR=0.96`、`ODT_SAT_FACTOR=0.93`，是物理正确的"路径到白"，但后面**没有任何校色把中间调饱和度/对比加回来**，所以整体发灰。
- 结论：降天空亮度只能治标（改不了地板/街道的灰）；改曲线/`gain` 会破坏已标定的 `key × gain` 耦合；**正解是新增 Color Grading 阶段 + 用仰角驱动它**。

### 1.3 现役后处理链（已核实）

`present_tonemap.wgsl` 的 `fs_main`（`shaders/post/present_tonemap.wgsl`）现役顺序：

```
HDR → (+ Bloom × strength) → × exposure_scale → 曲线(Narkowicz 或 FilamentAces) → apply_tonemap_strength → 写 LDR → SMAA → swapchain(sRGB 编码一次)
```

- 曲线输入色 `tonemap_input_color`（`shaders/common/tonemap_shared.wgsl`）= `(hdr + bloom*strength) * exposure_scale`。
- 曲线末端 `apply_tonemap_strength`（同文件）按 `tonemap_strength` 在"曝光后线性钳位"与"曲线输出"间 `mix`，默认 `1.0` 时原样返回曲线结果（与立案基线逐位一致）。
- **链上没有任何白平衡/对比/饱和度/LGG 校色阶段**——这正是本段要补的位置。

### 1.4 现役设置资源与 UBO（已核实，落点依据）

- **`BloomSettings`**（`render/passes/post/bloom.rs`，`driver/mod.rs` `init_resource`）：`enabled / strength(默认0.04) / tonemap / curve(默认 FilamentAces) / gain(默认6.13) / tonemap_strength(默认1.0)`。`BloomSettings` 镜像 `BloomParams`，是本段 `ColorGradingSettings` 的写法模板。
- **`ExposureSettings`**（`render/passes/post/exposure.rs`）：`mode(Manual/Auto) / key / min_scale / max_scale / rate_brighten…`。
- **Bloom 参数 UBO**：`BLOOM_PARAMS_SIZE = 32`（5×f32 + `tonemap_strength` + 2 垫），布局 `BloomParamsLayout`、打包 `pack_bloom_params`（`bloom.rs`）；**每帧写点在 `PostInput::write_slot_ubos`（`driver/render_loop/prepare/post.rs`）**。
- **present_tonemap 的 set2（group2）**：`b0` bloom_tex、`b2` bloom_sampler、`b3` bloom_params(uniform)——**`b1` 现为空闲**（可放校色参数 UBO，施工时钉明确认该 set2 布局是否与 `color_scope` 共用）。
- **9.9 颜色校验面板**（现役）：`ColorScopeSettings` / `ColorScopeTargets` / `shaders/post/color_scope.wgsl` 已在 **A/B 域测各通道 log2 直方图、C 域测 CbCr 色度**，`overlay/tool_window/color_scope.rs` 是 egui 页。**自动白平衡（§2 item 2）可复用这套 C 域 CbCr 读数做测光**，不必另起测光链。
- **后链束**：`PostChainDraw`（`render/passes/post/post_chain.rs`）字段 `tonemap / bloom_params_set / exposure_state_set / exposure / bloom / smaa_* / color_scope`；`record_to_ldr` 绑 `[frame_set, gbuffer_sampled, bloom_params_set, exposure_state_set]`。`PostInput` 在 `driver/render_loop/prepare/post.rs`。

### 1.5 "白平衡"与"曝光偏移"的区别（用户提问，写进计划备查）

两者**正交**，在 TOD 关键帧表里必须分列：

- **白平衡（色温 K 偏移）管"色"**：调 R/G/B 三通道**相对**增益，让"白"偏暖（+K，黄）或偏冷（−K，蓝），不改变整体亮度。例：日落 +600K 更暖、夜 −800K 更冷蓝。
- **曝光偏移（EV）管"亮"**：整体乘 `2^EV`，三通道**同比例**缩放，不碰色相。例：+0.3 EV 整体提亮 0.3 档。

### 1.6 TOD 标量来源（已核实）

- 每帧已有 `FrameLight.dir_to_light: [f32;4]`（`driver/view/lighting.rs`，取 `light_tf.back()`），其 y 分量即太阳仰角的 `sin`（符号方向施工时钉明）——**无需额外查询即可拿到仰角**。
- 另有 `SunOrbit { azimuth, elevation }`（`scene/mechanism/interaction/light_control.rs`）与 BRP `sun_get`（`remote/edit/scene.rs`）可取绝对值。
- **`MIN_SUN_ELEVATION = 0.0`**：当前仰角被夹在 `[0°, 89°]`，**到不了真正的夜**（无负仰角）。本段关键帧覆盖 `0°…89°`；"真正的夜/月光"不在本段主张（见 §2 边界、§6-D5）。

### 1.7 为什么独立成段（步骤 11 的显式例外）

- 步骤 11 其它段（11.1–11.7）第一判定线是"**零行为变化**"（结构回填）；11.8 是本步唯一的运行期**性能**段。**11.9 是运行期**画面质量**段**，判定线不是"零行为变化"，而是"默认中性时逐位一致 + 校色方向正确 + TOD 确定性 + 不破坏曝光标定与 9.9 面板"。这与步骤 11 "代码学习和结构优化"的字面不冲突的写法需在路线图与步骤 README 边界里显式标注（参照 11.8 的先例）。
- 与 11.4/11.5/11.6/11.7 文件不重叠；与 11.8（GI 门控）逻辑无关；与 9.9（颜色校验面板）**读取关系**——本段复用其 CbCr 测光做自动白平衡，但**不改 9.9 的 bins 布局与契约**。

---

## 2. 范围与边界

**范围（做）**

1. **Color Grading 阶段（item 1、4）**：新增 `ColorGradingSettings` 资源 + 参数 UBO，在 `present_tonemap.wgsl` 曲线之后（`apply_tonemap_strength` 之后、写 LDR 之前）施加校色，顺序：`白平衡(色温/色调) → 对比(pivot=0.5) → 饱和 → Lift/Gamma/Gain`（可选 LUT 留扩展位）。BRP `color_grading_set/get` + **新建独立的 ColorGrading 调色面板**（手动调色；面板可切自动模式，且自动模式下可手调自动配置，见 §6-D7）；不改 9.9 颜色校验页职责。
2. **自动白平衡（item 2）**：复用 9.9 的 C 域 CbCr 测光，计算**有界、慢速**的逐通道增益微调，并加"氛围门控"（黄金时刻/夜色不强中和）；**默认温和档或默认关**，绝不 gray-world 全量中和（见 §6-D2）。
3. **仰角预配置（item 3）**：新增一个帧侧系统，读太阳仰角（§1.6），按关键帧插值产出 `色温 / 曝光偏移 EV / 对比 / 饱和` 四元组，驱动校色与曝光；关键帧可配、默认值见 §6-D4。BRP `tod_grade_set/get` + 上述同一调色面板的关键帧编辑器（自动模式下可编辑关键帧与切手动/自动）。
4. **曝光偏移 EV 施加点**：EV 作为 `exposure_scale` 的倍率（`× 2^EV`，tonemap 前线性域），白平衡/对比/饱和在校色域（tonemap 后）——保持"亮度在曝光、颜色在校色"分层（见 §6-D6）。
5. 记录 11.9.4 的三时刻（日出/正午/日落）截图与判定线核销。

**边界（不做）**

- **不改 ACES 曲线数学**（`ACES()` 各步、`RRT/ODT_SAT_FACTOR`）、不改 `gain` 与 `OUTDOOR_EXPOSURE_KEY` 标定；校色是曲线**之后**的独立阶段。
- **不做全局图像自适应**：不引入 gray-world 全量自动白平衡、不引入"自适应对比/饱和"（会抖动、会抹平 TOD 氛围）。自动白平衡只做温和有界版（§6-D2）。
- **不改 9.9 颜色校验面板的 bins 布局/契约**；只**读**其 CbCr 测光。
- **不主张真正的夜**（仰角 <0）：当前 `MIN_SUN_ELEVATION=0.0`；是否放开负仰角/加月光另立（§6-D5），本段关键帧只覆盖 `0°…89°`。
- **不改 Bloom/SMAA/曝光模块的既有语义**；不改 BRP 既有方法名与字段语义（只增新方法与新字段）。
- 不改 `TonemapCurve` 枚举、不新增曲线。

---

## 3. 任务拆解

### 11.9.1 Color Grading 核心阶段（开工时建 `11.9.1-校色阶段与资源.md`）

1. 新增 `ColorGradingSettings` 资源（镜像 `BloomSettings` 写法）：`enabled / strength / temperature_k / tint / contrast / contrast_pivot / saturation / lift(rgb) / gamma(rgb) / gain(rgb)`，默认 `enabled=false` 且中性参数。
2. 新增 `ColorGradingParams` 参数 UBO + `pack_*`，接到 present_tonemap（优先放 set2 `b1` 空位；若与 `color_scope` 共用布局则改独立 group，施工时钉明）。每帧写点并进 `PostInput::write_slot_ubos`。
3. `present_tonemap.wgsl` 在 `apply_tonemap_strength` 之后加校色：白平衡（色温→通道增益）→ 对比（绕 `pivot` 提拉）→ 饱和（绕亮度）→ LGG；`enabled=false`/中性时**逐位返回原值**（守住默认一致性）。
4. BRP `color_grading_set/get`；新建独立 ColorGrading egui 面板（`ToolPage`），手动模式提供色温/色调/对比/饱和/LGG 手动调色滑杆（见 §6-D7）。
5. 产出：`11.9.1-校色阶段与资源.md`。

### 11.9.2 自动白平衡（开工时建 `11.9.2-自动白平衡.md`）

1. 复用 `color_scope` C 域 CbCr 测光（读取现有 bins，不改布局）取得色偏。
2. 计算有界逐通道增益（限幅 + 慢速时域平滑，沿用自适应速率的思路），**默认温和档/默认关**；加氛围门控（低仰角/夜色减弱或关闭校正，避免抹平 TOD 暖冷）。
3. 提供 BRP `color_grading_set` 的 `auto_wb` 开关与强度上限；在调色面板的自动模式区加：自动白平衡开关 + 强度/限幅/氛围门控配置（自动模式下手调这些“自动配置”）。
4. `cargo check/clippy` 通过；出"关/温和档"对比读数证明不抖动。
5. 产出：`11.9.2-自动白平衡.md`。

### 11.9.3 仰角预配置关键帧（开工时建 `11.9.3-仰角预配置.md`）

1. 新增帧侧系统：读太阳仰角（`FrameLight.dir_to_light.y` 反 asin，或 `SunOrbit` 查询），按关键帧（仰角→{色温, EV, 对比, 饱和}）做 `smoothstep` 插值。
2. 输出分流：`色温/对比/饱和` 写校色参数；`EV` 乘进曝光倍率（§6-D6）。
3. 关键帧默认值见 §6-D4；可配、可读回；BRP `tod_grade_set/get` + 调色面板的关键帧表编辑器（自动模式下可编辑关键帧、切手动/自动）。
4. 验证：同一仰角出同一参数（确定性）；扫仰角 0°/15°/45°/75° 读参数无跳变。
5. 产出：`11.9.3-仰角预配置.md`。

### 11.9.4 判定线核销与视觉验证（开工时建 `11.9.4-判定线核销.md`）

1. 三时刻（日出低仰角 / 正午高仰角 / 日落低仰角）截图（按《画面功能视觉验证》），A/B 校色开/关。
2. 按 §4 逐条核销；三处状态同步（路线图总览/当前位置/步骤 README）。
3. 产出：`11.9.4-判定线核销.md`。

---

## 4. 判定线草案

1. **默认中性逐位一致**：`ColorGradingSettings.enabled=false`（或全中性参数）时，present 输出与本段立案基线**逐像素一致**（守住"默认不改画面"）。
2. **校色方向正确**：调参 A/B 读图——提对比→暗部更暗亮部更亮、提饱和→更艳、色温 +K→偏暖/−K→偏冷，方向可读、无通道越界撕裂。
3. **自动白平衡有界不抖**：慢速 + 限幅；全帧 CbCr 偏差收敛但**保留 TOD 冷暖**（黄金时刻仍暖、夜色仍冷）；无 pump；默认档对画面无可感破坏。
4. **TOD 预配置确定性**：同一仰角恒出同一参数；扫 `0°/15°/45°/75°` 参数连续无跳变；日出/正午/日落三档读图方向符合预期（低仰角暖+饱和高、正午中性、高仰角略暖）。
5. **不破坏曝光标定**：EV 偏移不改 `key × gain` 基线（室内 `0.01305` / 户外 `0.04` 不动）；自动曝光不把 TOD 明暗对比自动抹平；`min_scale/max_scale` 覆盖当前仰角范围。
6. **不破坏 9.9 面板**：`color_scope` B/C 域读数与校色/曝光变换一致；面板收起零成本；开关前后画面一致。
7. **窄口 + 零回归**：`git diff` 只涉及后处理链（`present_tonemap.wgsl`、`tonemap_shared.wgsl`、`post/*.rs`、新增校色/TOD 文件、`prepare/post.rs`、`draw_frame.rs`、BRP/egui）；`cargo test -p ash_renderer --lib` 通过数不低于基线、clippy 零新增、无新 VUID。
8. **视觉验证**：按《画面功能视觉验证》出三时刻截图并读图通过（不靠口头）。

---

## 5. 风险与回退

- **自动白平衡抹平 TOD**：缓解——默认温和/默认关 + 氛围门控（低仰角/夜色减弱）+ 限幅慢速；主要靠 §3 关键帧给艺术白平衡，不靠 gray-world。
- **校色破坏 9.9 契约**：缓解——校色用独立 UBO，不改 `BloomParams`/`color_scope.wgsl` 的 bins 布局；只读 CbCr 测光。
- **EV 偏移与自动曝光打架**：缓解——分层清晰：EV 是 `exposure_scale` 倍率（线性域），WB/对比/饱和在校色域；EV 偏移只加在每个仰角的固定量上，不参与自适应反馈环。
- **夜间不可达**：缓解——明确本段范围 `0°…89°`，真 night 另议（§6-D5），不冒充支持全夜。
- **渲染域判断错（在 sRGB 而非线性域校色）**：缓解——`present_tonemap` 写 LDR UNORM、sRGB 编码在 swapchain 写时做一次；校色施加在线性显示值上，施工时以像素读数和方向 A/B 验证。
- **回退**：本段独立成段，`git revert` 不影响 11.4–11.8 与 9.9/9.11。

---

## 6. 待决项（已按推荐拍板，开工实测只校准不翻选择）

> 2026-12-07 用户「先按推荐定计划」；下列 D1～D7 按推荐执行，开工时只做实测校准（关键帧数值、限幅、UBO 绑定），结论不翻默认选择，除非实测直接反驳。

- **D1 校色落点（已定：曲线之后、写 LDR 之前，独立参数 UBO）**：校色施加在 `apply_tonemap_strength` 之后的线性显示值上；参数走独立 `ColorGradingParams` UBO（优先 set2 `b1`），**不扩 `BloomParams`、不改 `color_scope` 契约**。理由：最小侵入、不影响 9.9 读数、`enabled=false` 时逐位一致最好守。
- **D2 自动白平衡口径（已定：温和有界，默认温和档、可关；2026-12-09 用户要求改为默认开，仍在温和档内）**：复用 9.9 C 域 CbCr 测光；逐通道增益**限幅 + 慢速时域平滑**，并加氛围门控（黄金时刻/夜色减弱或关闭）；**不做 gray-world 全量中和**。默认给"温和档"或"关"，二选一在 11.9.2 按读数定（以不抖动、不抹平 TOD 为准）。
- **D3 TOD 驱动标量（已定：仰角）**：取 `FrameLight.dir_to_light` 的 `y` 反 asin 作为仰角（无需额外查询），符号方向施工时钉明；若与 `SunOrbit` 有歧义则退化为读 `SunOrbit.elevation`。单标量驱动、确定性、无反馈环。
- **D4 关键帧参数集（已定：四元组 + 起始值）**：每关键帧 `{色温(K偏移), 曝光偏移EV, 对比@pivot0.5, 饱和}`。起始建议（施工实测再调）：

  | 时刻 | 仰角 | 色温(K) | EV | 对比@0.5 | 饱和 |
  |---|---|---|---|---|---|
  | 地平线/黄昏 | 0°–5° | −800（冷） | −0.3 | 1.15 | 0.90 |
  | 黄金时刻 | 5°–15° | +600（暖） | +0.2 | 1.12 | 1.25 |
  | 上午/下午 | 25°–50° | +200 | 0 | 1.08 | 1.15 |
  | 正午 | 65°–89° | +500 | +0.1 | 1.05 | 1.10 |

  插值用 `smoothstep`，不分段跳变。对比 pivot 固定 0.5（本段不暴露 pivot 为独立旋钮，除 `ColorGradingSettings` 内部默认）。
- **D5 真 night 范围（已定：不在本段）**：`MIN_SUN_ELEVATION=0.0` 使仰角到不了负值，本段不放开、不加月光；关键帧覆盖 `0°…89°`。真 night 需要光照侧配合（月/灯/负仰角），另立段，已登记[外置拓展需求条目 24](../../外置拓展需求/外置拓展需求.md)。
- **D6 EV 施加点（已定：曝光倍率，线性域）**：EV 偏移作为 `exposure_scale` 的倍率 `× 2^EV`，作用于 tonemap 前线性域；白平衡/对比/饱和在校色域（tonemap 后）。这样"亮"与"色"分层，且不参与自动曝光反馈环。EV 若发现与自动曝光交互不良，退化为校色域的整体 gain 仅在读图不过时采用。
- **D7 校色面板（已定：独立面板 + 手动/自动切换，自动配置可手调）**：2026-12-07 用户追加——ColorGrading 要单独做一个面板做手动调色，该面板也可切自动模式，自动模式下能手调“自动配置”本身。落地：
  - 新建**独立的 ColorGrading egui 面板**（`ToolPage`），与 9.9 颜色校验页分工——9.9 是“温度计（只测不改画面）”，本面板是“调色台（改画面）”，不合并、不改 9.9 职责。
  - **手动模式**：直接调 `ColorGradingSettings` 字段（色温/色调/对比/饱和/LGG），实时 A/B。
  - **自动模式**：展示由自动白平衡（11.9.2）+ 仰角关键帧（11.9.3）产出的最终参数；同时**允许手调“自动配置本身”**——自动白平衡的强度/限幅/氛围门控、关键帧表（仰角→四元组）、EV 施加开关；改配置即时重算输出。
  - 手动/自动可切换，切换不丢各模式已设值；面板与 BRP（`color_grading_set` / `tod_grade_set`）写同一份资源（面板只是前端，不双份存储）。
