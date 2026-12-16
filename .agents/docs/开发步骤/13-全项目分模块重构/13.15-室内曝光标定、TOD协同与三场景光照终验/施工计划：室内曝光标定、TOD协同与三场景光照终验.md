# 施工计划：室内曝光标定、TOD 协同与三场景光照终验

> 所属步骤：[步骤 13：全项目分模块重构](../README.md) ｜ 段入口：[13.15 README](README.md) ｜ 专题总纲：[室内光照修复四段拆解](../施工计划：室内场景光照缺陷修复四段拆解.md)
> 状态：🚧 待合入（2026-12-16 已在任务分支 `goal/13.15` 完成全部 3 小步施工、D5 方案 A 落地与三场景联合终验，待通过 `/merge-chain` 合入主干后正式收官）

**一句话说明**：本计划在 `13.12`～`13.14` 恢复真实室内物理 HDR 亮度分布后，校准 `ExposureSettings` 暗适应上限与 `TodGradeSettings` 在封闭室内的协同机制，并完成 `zero_day`（室内自发光）、Sponza（半室内中庭）与 Emerald Square（大型户外街区）三场景的联合画质、直方图、性能与 93 BRP 接口回归终验，为步骤 13 追加修复正式收口并衔接步骤 `14.1` 开工；本段不重做夜景直方图曝光（归 `15.2`）、不修改 ACES 色调映射曲线本体，也不越界处理 SSR 耗时改造（外置 `#20`）。

---

## 1. 覆盖范围与现役问题实证

覆盖目标：`src/render/passes/post/{config/exposure.rs, config/tod_grade.rs, config/ranges.rs, config/presets.rs, port/exposure_port.rs, port/color_grading_port.rs, post_gpu.rs}`、`src/driver/render_loop/prepare/post.rs`、`shaders/post/exposure.wgsl`（仅当实测确需调整测光细节时，不改算法框架）。

### 1.1 自动曝光上限与中灰配比在纯自发光室内偏紧（属实）
- **源码与实机证据（2026-12-16）**：
  - `src/render/passes/post/config/exposure.rs:93-105` 默认：`mode = Auto`、`key = 0.01305`、`min_scale = 0.05`、`max_scale = 4.0`；与 `BloomSettings::default().gain = 6.13` 乘积 `key × gain = 0.08`（低于摄影 18% 中灰约 1.17 EV）；
  - `zero_day` 在仅堵住太阳穿墙漏光（仍残留 35% 室外蓝天 IBL 穿透）时，`avg_log2` 已降至 `-6.48`（对应 `scale ≈ 1.16`）；在 `13.13` 压掉蓝天穿透且按 `13.14` 恢复纯自发光真实物理能量后，封闭暗室局部机位的 `avg_log2` 预计落在 `-7.5 ~ -9.5 EV`（具体数值以 `13.14` 收官后实测为准），若 `max_scale` 停留在 `4.0`（最高仅补偿到 `avg_log2 ≈ -8.26`），暗室极易顶死天花板显得偏暗。
- **既有单测锚点约束**：`exposure.rs:230-239` 的 `default_key_matches_accepted_baseline_exposure` 锁定了 `scale_for(-6.261)`、`scale_for(-7.9)` 与 `scale_for(-2.873)` 的断言区间；若调整默认 `key` 或 `max_scale`，必须以三场景实测为准同步审慎校验或更新锚点单测并记录理由。

### 1.2 室外 TOD 校色在封闭无窗室内产生违和偏色（属实）
- **源码定位**：`src/render/passes/post/config/tod_grade.rs:27-81` 默认 `enabled: true`，直接按太阳仰角在 5 条室外关键帧之间插值（`-90° → 1600 K / +1.5 EV`，`30° → 6200 K / 0.0 EV`）；
- **问题表现**：全封闭室内机房没有任何室外日光主导照明，一旦用户在调试面板或中键把太阳压到地平线以下，全屏会被强行染成 1600 K 极暖黄并叠 `+1.5 EV` 亮度跳变，违背室内人工/自发光照明物理逻辑。

---

## 2. 目标改动方案与验收口径

### 2.1 室内外统一曝光上限校准
- 在 `13.12`～`13.14` 全部落地后，先固定 `zero_day`（前景/深处/面向灯板三机位）、Sponza（中庭/暗拱廊两机位）与 Emerald Square（晴朗大街/楼影两机位）采集真实 HDR `avg_log2` 与三域直方图；
- 优先放宽 `ExposureSettings::default().max_scale`（如 `4.0 → 8.0~12.0`，同步核对 `POST_PARAM_RANGES` 合法上限不低于新默认值），并验证 `key` 是否维持 `0.01305` 或微调至更平衡的室内外折中值（确保不破坏 Sponza / Emerald 白天不过曝、暗廊不灰雾）。

### 2.2 封闭室内 TOD 协同策略（依 D5 拍板二选一）
- **方案 A（推荐 · 平滑自动衰减）**：读取本帧已有轻观测信号（如屏幕天空像素占比与/或 SCGI 相对室外 IBL 宏观可见度均值，**零新增重型 GPU 回读**，复用现有 `color_scope` / `scgi` 或上一帧异步低频统计），经时间低通平滑产出 `outdoor_factor ∈ [0, 1]`，把 TOD 输出 `TodGradeOutput` 向 D65 中性 `(6500 K, 0 EV, 1.0, 1.0)` 按 `outdoor_factor` 线性插值：户外 `1.0` 原样生效，密闭无窗室内平滑回中性；
- **方案 B（轻量显式预设）**：保持 TOD 纯函数不引入跨帧状态依赖，在 `GRADING_PRESETS`（`passes/post/config/presets.rs`）补齐“室内中性（关 TOD）”一键预设并允许 BRP/UI 快速切换。
- 无论采用哪种方案，均须保证 `tod_grade_get` / `tod_grade_set` / `color_grading_get` / `color_grading_set` / `grading_presets_list` 既有 JSON 契约 100% 向后兼容。

### 2.3 三场景联合光照终验矩阵
在 `zero_day`、Sponza、Emerald Square 三个场景（Release 1600×900，开启 Validation Layer + SyncVal）执行统一终验：
1. **视觉与直方图验收**：`frame_dump` 截图逐张读图验证 + `color_scope_get` Domain C 分布（`dark5%`、`p50`、`p90`、`high5%`）对比 2026-12-16 诊断基线；
2. **太阳扫描与暗室稳定性**：`sun_set` 从正午 `60°` 扫至地平线以下 `-15°`，确认 `zero_day` 封闭室内无穿墙光斑、无蓝天倒影、无 1600 K 异常强暖偏色；
3. **性能与显存对账**：对比 `13.11` 双场景基线（Sponza VRAM `621.98 MiB` / GPU p50 `4.156 ms`；Emerald VRAM `2233.23 MiB` / GPU mean `5.218 ms`），如实记录 `13.12`～`13.15` 带来的精确增减；
4. **工程卫生与接口**：`cargo test`、`cargo clippy --all-targets -- -D warnings`、93/93 BRP 兼容、生产逃生口 0、非白名单 `#[allow]` 0；
5. **文档收口**：回填 `13.12`～`13.15` 段 README、步骤 13 README、路线图与执行记录归档，将下一步指针切回 `14.1`。

---

## 3. 分任务施工拆解

### `13.15.1` 实测三场景真实 HDR 分布并校准自动曝光参数
1. 在 `13.14` 收官分支上采集三场景多机位 `avg_log2`、`adapted_log2`、`scale` 与 `color_scope_get` 直方图。
2. 更新 `ExposureSettings::default()`（及 `POST_PARAM_RANGES` 与 `exposure.rs` 单元测试），使 `zero_day` 暗室不顶死曝光上限，且 Sponza/Emerald 维持合理中灰与高光余量。

### `13.15.2` 落地封闭室内 TOD 协同保护
1. 按用户拍板的 D5 方案实施室内 TOD 保护（方案 A 自动门控或方案 B 室内预设），确保不破坏既有 `tod_grade_*` / `color_grading_*` BRP 协议与原子校验。
2. 补齐对应单测（太阳仰角 `-90°..90°` 在户外与封闭室内两态下的输出行为、平滑防闪烁与边界值）。

### `13.15.3` 三场景联合终验与步骤 13 收官文档同步
1. 在 `zero_day`、Sponza、Emerald Square 跑完完整光照视觉对比、太阳扫描验证、性能/显存账本与 93 BRP / Validation + SyncVal 回归。
2. 产出 `13.15.3` 终验报告，回填步骤 13 README、路线图（状态更新为全段收官、下一步指向 `14.1`）与执行记录归档。

---

## 4. 判定线草案

1. `zero_day` 直方图与视觉改善：`color_scope_get` Domain C 脱离诊断基线的撕裂双峰（`dark5% = 21.3%`、`p50 = 0.125`、`p90 = 0.851`），暗部机械细节清晰可见、主灯带不过曝成白板、自动曝光落在合理调节区间而不顶死 `max_scale` 上限。
2. 太阳仰角鲁棒性：在 `zero_day` 将太阳仰角调至 `-15°` 时，密闭室内不会出现违和的 1600 K 强暖偏色或异常曝光跳变；Sponza / Emerald 户外日落仍保持原有温暖晨昏氛围。
3. 双场景基线守卫：Sponza 与 Emerald Square 画质、显存与 GPU 耗时相对 `13.11` 基线无异常回退，4 项光照修复的综合显存/帧时成本在终验报告如实入账。
4. 全仓质量底线：`cargo test -p ash_renderer`、`cargo clippy -p ash_renderer --all-targets -- -D warnings`、93/93 BRP 接口、生产逃生口 0、非白名单 `#[allow]` 0、Validation + SyncVal **0 VUID / 0 SYNC / exit 0**。

---

## 5. 边界（本段明确不做）

- 不做 256-bin 百分位裁剪夜景自动曝光与暗视觉蓝移脱饱和（留归步骤 `15.2` 夜晚与夜空系统）。
- 不修改 `present_tonemap.wgsl` 的 Filament ACES 有理拟合公式与色域变换矩阵。
- 不在本段修改 `ssr.wgsl` 的步进结构或解决其 `3.40 ms` 双次步进耗时（继续归 [外置拓展需求](../../外置拓展需求/外置拓展需求.md) `#20`）。
- 不提前开展步骤 14 工具/加载优化。

---

## 6. 待拍板点

- **D5**：TOD 校色在封闭室内的协同方式——方案 A（按本帧可见天空/宏观天光可见度平滑衰减 TOD 权重，零手动操作且户外 100% 原样）vs 方案 B（保持 TOD 纯函数、新增室内中性预设由用户手动切换）。默认倾向方案 A（开工前确认是否接受轻度跨帧平滑状态）。

---

## 7. 风险与回退

- **风险 1**：过度提高 `max_scale` 在全黑空场景或无灯纯黑贴图区域可能放大暗部噪点与低精度量化条带。
  - **应对**：将 `max_scale` 限制在实测需求上限（如 `8.0~12.0` 而非无限放大），并在全黑负例下抽查暗部噪点与 8-bit sRGB 量化带。
- **风险 2**：若方案 A 用低频信号门控 TOD，相机快速进出室内门洞时若无时间平滑可能引起色温闪跳。
  - **应对**：复刻 `exposure` / `auto_wb` 同款指数低通平滑（按 `dt` 收敛），并用连续进出室内的漫游帧验证无跳变。
- **回退**：曝光标定与 TOD 协同分笔提交，互不耦合，任意单笔可独立回退。

---

## 8. 参考材料

- [室内光照修复总计划](../施工计划：室内场景光照缺陷修复四段拆解.md)
- [9.9 室内外色调与曝光标定](../../9-表面缓存全局光照/9.9-ToneMapping颜色校验面板/说明：室内外色调与曝光标定.md)
- [11.9 ColorGrading 与 TOD 预配置](../../11-代码学习和结构优化/11.9-ColorGrading与TOD预配置/README.md)
- [13.11.3 双场景终验报告](../13.11-全仓卫生收口与双场景全量核销/13.11.3-双场景全量性能与93BRP终验报告.md)
- [画面功能视觉验证](../../../../rules/画面功能视觉验证.md)
