# 施工计划：SCGI 收敛提速高档位精度与动态室内外一致性

本计划全面打通 SCGI 的稳态收敛速率、High/Ultra 体素空间分辨率、动态物体/太阳与流送响应、高吞吐保序碎片整理，以及室内外高光、透明物体与 SSAO 细节的无缝协同——修掉 R2 序列受轮转跳帧共振塌缩、取消预算充裕时的强制跳过、随画质档位升级 `volumeResolution`、废除移动物体 1m 外冻结与室内看窗外太阳误冻结、升级 `workgroup` 前缀和保序 `Defrag` 与真实半径世界滤波，并用逐像素天空开放度、透明前向只读 SCGI 查表与 SSAO 半分辨率双边去噪收尾；本段不改诊断探针、调试视图与全仓失真注释清理（归 `17.8`）。

> 状态：**⬜ 待开工（2026-12-27 已立案）** ｜ 所属步骤：[步骤 17 README](../README.md) ｜ 段入口：[17.7 README](README.md) ｜ 五段总纲：[SCGI 对照 Unity URP 深度优化五段拆解](../施工计划：SCGI对照Unity-URP深度优化五段拆解.md)

---

## 一、当前现状核实（2026-12-27 源码实查）

1. **R2 序列轮转塌缩 + 强制跳槽 + High/Ultra 体素锁死 + 半径缩水与焦点突跳（属实）**：`estimation.wgsl:491-503` 用原帧号 `gi.frame.x` 乘 `samples` 导致 `effective_stride > 1` 跳采 R2 发生数论共振（Low 冻结前 78.5% 半球未采）；`estimation.rs:125` `budget_stride.max(min_rot)` 在预算充裕时仍强跳 66.7% 槽；`quality.rs:7-89` 未把 `res` 纳入 High/Ultra（锁死 `32` / `0.5m`）；`volume.rs:27, 395-417` 的 2 体素滚动加 `0.88R` 令最细级联有效体积缩水 44%，且 `resolve_volume_focus` 在 `0.55 * outer_r` 处存在 12～30m 阶跃跳变。
2. **动态移动 1m 外冻结 + 局部方差漂移被乘零锁死 + 残影提前冻死（属实）**：`estimation.wgsl:471-477` 在 `patch_gate_on` 下脏球内归零沸腾、1m 外硬 `return;` 冻结，同时 `gate.rs:513-545` 因任意小物体移动拉满 16 帧全屏 `strong_global`；`estimation.wgsl:451-455` 把 `local_change` 乘上 `saturate(patch_global_drive * 3.0)`，全局信号 0.58s 归零后局部漂移完全失效（9.55s 滞后），且 `eviction.wgsl:84` 仅按 `update_count` 判收敛致流送残影永久冻死。
3. **`enclosed_indoor` 误冻结窗外阳光 + `GiEnvKey` 漏检 + `ibl_enabled == 0` 丢 SCGI（属实）**：`scheduler.rs:208-214` 仅凭相机头顶 64 射线清零冻结门控太阳与环境重烘信号；`gate.rs:88-112` 漏检 `ibl_enabled`/`ibl_intensity`/`sky_uniform`；`gbuffer_composite.wgsl:160, 313` 关 IBL 时一刀切丢弃人工光 SCGI 而宿主仍全速空跑 18 步光追。
4. **Defrag 慢 256 倍且零空洞搬移 96.9% + `eviction` 误测开关 + `spatial_filter` 旋钮失效（属实）**：`defrag.wgsl:98-146` 每波仅 512 槽（Med 1,024 槽/帧，满池需 64 帧才翻页），奇偶两段 `atomicAdd` 在零空洞区仍洗牌搬移 96.9% 活槽且翻页后同帧多余波重扫；`eviction.wgsl:62` 误测 `multi_bounce` 代替 `gi.ring.w`（`bounce_alloc`）致过期槽双倍驻留 480 帧；`spatial_filter.wgsl:102, 122-128` 未将 `radius_cells` 乘进位移、对角步长 `1.414·v`、中心权重仅 7.7%～17.2% 且越出级联外球不回退粗级联。
5. **相机头顶标量高光门控、透明物体裸吃晴空、漫反射缺菲涅尔与 SSAO 暗角麻点（属实）**：`estimation.wgsl:726-736` 与 `gbuffer_composite.wgsl:176-187` 用相机头顶标量 `outdoor_sky_gate` 控制全屏高光，导致“室内看窗外高光全灭 / 室外看室内倒灌蓝天”，且 `apply_scgi`/`reflection_composite.wgsl:150-155` 输入的 `NoV`/粗糙度口径与 `ibl_environmental` 不一致；`transparent_forward.wgsl:108-140` 无室内 SCGI；`gbuffer_composite.wgsl:167` 未乘 `1 - ibl.f_env`；`ssao.wgsl` 半分辨率 12-tap IGN 缺空间双边去噪与 `direct_ao_strength`。

---

## 二、分任务施工方案（1:1 对应独立提交）

### `17.7.1` 修复 R2 轮转塌缩、释放稳态轮转、升级高档位体素分辨率与连续焦点

1. 修改 `estimation.wgsl:491-503`：用连续轮转步数 `turn_index = select(gi.frame.x, gi.frame.x / effective_stride, !is_priority && effective_stride > 1u)`（或累计更新次数）驱动 R2 `sample_offset`；将 `cell_seed` 升级为 3D 蓝噪声空间相位使相邻体素误差高频反相，并按当帧 `(has_sun, lights, emissive)` 动态计算 `estimation.rs` 的 `rays_per_sample` 释放纯室外 1.5× 样本预算。
2. 修改 `quality.rs` 与 `gi_feature.rs`：Medium / High 稳态 `rotation_stride` 降为 `1`（仅超 `budget` 时由 `budget_stride` 兜底）；`QualityPreset` 纳入 `res`（如 High `48` / Ultra `64`，变化时走已有表热重建）并让 Low 档关闭 `multi_bounce`/`spatial_filter`；解除 `short_hysteresis` 在 `0.75` 的截平。
3. 修改 `volume.rs` 与 `cell.wgsl`：恢复 `SCROLL_VOXEL_STEP = 1` 与 `cascade_radius = v * max(res * 0.5 - 0.55, 0.5)`（抖动带收窄至 `[0.93R, 1.0R]`），将 `resolve_volume_focus` 改为 C⁰ 连续钳位消除 12～30m 阶跃跳变。

### `17.7.2` 修复动态移动 1m 外冻结与局部方差漂移自适应收敛

1. 修改 `estimation.wgsl:471-477`、`emissive_plan.wgsl`、`scheduler.rs:323-403`、`gate.rs:513-545`：废除脏球外面片硬 `return;` 冻结，脏球内改为温和回退 `min(old_count, 8u)`（兼顾旧位置包围球），`model_only` 小位移不触发全屏 16 帧 `strong_global`。
2. 修改 `estimation.wgsl:451-455, 684-698` 与 `eviction.wgsl:84`：解开高显著性局部漂移（`rel_drift > max(0.35, rel_sigma * 2.5)`）对 `patch_global_drive` 的硬乘零锁死，方差样本改回 Welford 无偏公式并用当帧新方差算 `rel_sigma`；`eviction.wgsl` 统计 `wg_converged` 额外校验 `short_mean` 与当前辐照度相对偏差 `<= 0.15` 防残影提前冻死。

### `17.7.3` 修复 `enclosed_indoor` 误冻结窗外、`GiEnvKey` 漏检与无 IBL 人工光 SCGI

1. 修改 `gate.rs:88-112` 与 `scheduler.rs:208-214`：`GiEnvKey` 补齐 `(ibl_enabled, ibl_mode, ibl_intensity, sky_uniform)`；冻结门控禁止用 `enclosed_indoor` 屏蔽太阳/环境变更（交由已有逐格 `stats.mean.w` 保护真正暗室格）。
2. 修改 `gbuffer_composite.wgsl:160, 313`：当 `frame.scgi.x != 0 && frame.ibl_enabled == 0` 时，按覆盖率 `cov` 用 SCGI 漫反射替换常量 `ambient`，使关闭天空 IBL 的纯人工光室内同样享受多跳全局光照。

### `17.7.4` 升级保序高吞吐 `Defrag`、修正 `eviction` 与 `spatial_filter` 真实半径/权重

1. 修改 `defrag.wgsl` 与 `scheduler.rs:412`：用 256 元 `var<workgroup>` 前缀和替代奇偶两次 `atomicAdd`（零空洞时零字节搬移且严格保序），翻页后同帧剩余波早退；高水位（`>= 3/4` 容量）或大滚动释放帧自动提升 `defrag_waves` 至 `16~32`。
2. 修改 `eviction.wgsl:62` 与 `bounce_alloc.wgsl:63`：将降级续命判据从 `(gi.frame.z & 1u)` 修正为 `gi.ring.w != 0u`，并收紧离屏建槽为 `rank <= 1`。
3. 修改 `spatial_filter.wgsl:52-165` 与 `temporal_filter.wgsl:48-85`：对角偏移归一化并真实乘 `clamp(push.radius_cells, 0.0, 2.5)`，中心 `self_weight = 1.0`、8 邻总权降至 `2.0`（中心占比 `>= 33%`），越出级联外球时回退查询 `cascade + 1`，缓曲面同桶未命中补切向微偏跨桶一次试探；将可选世界时域后滤波权重上限调至 `0.65~0.92`。

### `17.7.5` 逐像素天空可见度、透明物 SCGI、漫反射菲涅尔与 SSAO 双边去噪及三场景终验

1. 用逐 Patch 已统计的天空/太阳可见度经屏幕链输出逐像素天空开放度，替代全屏相机头顶标量 `outdoor_sky_gate`；统一 `gbuffer_composite.wgsl` 与 `reflection_composite.wgsl` 输入 `ibl_local_specular_occlusion` 的翻正 `no_v` 与展宽粗糙度，并对间接漫反射乘 `max(1 - ibl.f_env, 0)` 防光滑介电体掠射边缘近 200% 发白。
2. 在 `transparent_forward.wgsl` 复用只读 GI 缓存描述符集做单次 O(1) 查表，消除室内玻璃/透明物吃室外晴空刺眼发白。
3. 在 `ssao` 增加半分辨率双边空间去噪（复用 `SsaoTargets` 内部贴图不触碰外部管线）并开放 `direct_ao_strength` 柔和压实无影点光下的接触缝。
4. 在 Sponza（拱廊看中庭转太阳 + High/Ultra 档差）、Zero Day（移动物体 + 暗室透明玻璃 + 关 IBL 纯人工光）与 Emerald Square（高速漫游池水位与 Release 耗时）完成全量实机验图与回归。

---

## 三、验收标准草案（判定线）

1. **收敛提速与高档位精细度可量化拉开**：稳态 48 帧收敛速度较改造前提升约 3 倍且 Low/Med/High 零 R2 方向缺失；High (`48`) / Ultra (`64`) 在 Sponza 与 Emerald 柱础/檐口细节肉眼清晰优于 Medium。
2. **动态与室内外零反常冻结**：Sponza 一楼拱廊下看中庭旋转太阳实时刷新且窗外高光不灭；物体连续移动期间 1m 外阴影与反弹平滑跟手不冻结、无全屏 16 帧闪烁；Zero Day 室内玻璃不刺眼发白，关 IBL 仍有完整灯带/点光多跳 GI。
3. **满池大位移零分配失败与工程底线**：高速漫游/瞬移后数帧内完成 `Defrag` 翻页回收，`COUNTER_FAILED == 0`；SSAO 墙角无 2×2 麻点；全仓 11 包单测、0 告警、116 BRP、文件 ≤ 700 行与 Release 流畅余量全过。

---

## 四、边界（本段明确不做）

- 不改 `Frozen` 态探针保活、调试视图色表与历史失真注释（留归 `17.8`）。
- 不引入运行时动态 RenderGraph、离线探针（外置 `#18`）或速度缓冲/TAA（归 `19.6`），不改 Bevy 上游源码。
