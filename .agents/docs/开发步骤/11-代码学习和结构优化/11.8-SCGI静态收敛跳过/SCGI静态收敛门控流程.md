# SCGI 静态收敛门控：从一帧的入口到冻结/解冻的落点

> 本段（11.8）引入了新机制：在现有 SCGI 播放链**之上**加一层"本帧录不录"的调度判定。
> 这篇走读面向下一个读代码的人：一帧里门控在什么时候被判、信号从哪来、冻结帧少做了什么、
> 恢复为什么不会断历史。验收数字与判定线归[11.8.4 判定线核销](11.8.4-判定线核销.md)，
> 这篇只讲结构与数据流。
> 生成日期 2026-12-07。

## 一、全景：门控夹在谁和谁之间

11.8 没有引入新的 GPU 资源、没有新的 WGSL、没有新的 `TimestampPoint`。它只在**已有的一帧时序**里插了一个判定点，输出一个布尔，决定"这条链本帧录不录"。

| 层 | 内容 | 位置 |
|---|---|---|
| **信号层** | 五路"静没静"的观测：相机、账本脏集、灯光、环境、IBL 重烘 | 现成字段派生，零额外 readback |
| **判定层**（本段新增） | `step_gi_gate` 纯函数：五路 → 累计帧数 → 收敛 → 冻结布尔 | `render/passes/gi/mod.rs:221` |
| **承载层** | `GiGateState` 活在 `GiFrameLocal` 里（`Local<_>`，不进世界） | `driver/render_loop/prepare/gi.rs:31` |
| **发布层**（本段新增） | 快照写进 `SurfaceCacheTable.gate`，成为 BRP 唯一可见面 | `render/resident/tables/surface_cache_table.rs:437` |
| **消费层** | ① `prepare_gi` 要不要早退 ② `scgi_consumer_enabled` 要不要让合成读旧图 | `prepare/gi.rs:120`、`draw_frame.rs:304` |

**关键设计权衡**：判定层做成**纯函数**（`step_gi_gate` 不碰 Bevy 世界、不读环境变量），所以能写 9 个单测覆盖五路失效与边界；环境变量解析也单独拆成 `parse_gate_config` 纯函数，只有 `gi_gate_config()` 是读进程环境的薄壳。这样并行测试不会互踩环境变量。

**为什么快照要进 `SurfaceCacheTable` 而不是新开资源**：BRP 只读 `Res`，读不到 `Local<_>`。判定线⑧要求门控可观测，就只能挂在一个已经能被 BRP 读到的表上。选 `SurfaceCacheTable` 是因为它本来就在 `gi_stats` 的读取路径里。

## 二、新文件/改动分工表（一层一句话）

| 文件 | 职责 |
|---|---|
| `render/passes/gi/mod.rs` | 门控**纯逻辑**：常量、配置解析、环境指纹、信号束、状态、迁移函数、快照，+ 9 个单测 |
| `driver/render_loop/prepare/gi.rs` | `GiFrameLocal` 加两个字段；`prepare_gi` 加第三个参数与冻结早退分支 |
| `driver/render_loop/draw_frame.rs` | 每帧组装信号、推进状态机、发布快照；`scgi_consumer_enabled` 加第三输入 |
| `scene/mechanism/assets/instance_ledger.rs` | 两个**只读**访问器：`is_quiescent`（场景静没静）、`parity_dirty_pending`（奇偶脏集有没有货） |
| `render/resident/tables/surface_cache_table.rs` | 承载快照：加 `gate` 字段 + `gate()`/`publish_gate()` |
| `remote/features/gi.rs` | `gi_stats` 输出 `gate` 对象（16 个只读字段） |
| `render/mod.rs` | 只扩 `pub use` 导出清单 |

## 三、一帧的走读

设当前是稳态静止场景（Sponza，相机不动，账本已清空）。

1. **帧首取样**（`draw_frame.rs:144-145`）——**顺序是硬要求**：
   ```rust
   let ledger_quiescent = scene.ledger.is_quiescent();
   let parity_pending   = scene.ledger.parity_dirty_pending();
   ```
   这两行必须在 `draw_frame.rs:146` 的 `ParityDirty::take(&mut scene.ledger, slot)` **之前**。`take` 会把 `model_dirty`/`lod_dirty` 两套奇偶集取走清空；移动之后再去问，永远得到"没有脏"——一个只在有变更时才会暴露的静默错误。

2. **组装信号**（`draw_frame.rs:191-197`）：
   - `scene_clean = ledger_quiescent && !parity_pending`（两个来源缺一不可：前者管逐帧计数，后者管被取走的奇偶集）
   - `light_writes_total`：灯源脏行累计写入数，交给状态机跨帧比较
   - `env_key`：方向光 + 光色 + 环境光的按位指纹
   - `env_bake = !ibl_plan.is_empty()`：本帧要不要重烘 IBL

3. **取 `camera_static` / `history_ready` / `frame_index`，再推状态机**（`draw_frame.rs:198-211`）：
   ```rust
   let camera_static = view.view_proj == gi_local.prev_view_proj && gi_local.was_enabled;
   let history_ready = gi_local.was_enabled && gi.scgi.initialized();
   let frame_index   = gi_local.frame_index;
   let gate = step_gi_gate(&mut gi_local.gate, gate_config, gate_signals,
                           camera_static, history_ready, debug_view, frame_index);
   ```
   先取成局部变量是**借用检查的硬约束**：`step_gi_gate` 要可变借 `gi_local.gate`，实参里再读同结构体的其它字段会被拒（E0502）。

4. **状态机内部**（`render/passes/gi/mod.rs:221`）：五路全静才 `static_frames += 1`，否则清零；连续到 `STATIC_FRAMES_TO_FREEZE`(32) 才算 `converged`；再叠 `history_ready && !debug_view && !refresh_due` 才 `frozen = true`。冻结时 `frames_since_full += 1`、`skipped_total += 1`；**非冻结时**才 `frames_since_full = 0` 且 `last_full_frame = frame_index`。

5. **发布快照**（`draw_frame.rs:212`）：`gi.tables.publish_gate(gate)`。这一份快照既供本帧后续消费，也是 BRP `gi_stats.gate` 的来源。

6. **消费一：`prepare_gi` 要不要早退**（`prepare/gi.rs:120`）：
   ```rust
   if gate.frozen { return Ok(None); }
   ```
   位置在 `!settings.enabled`（`:98`）与无相机（`:103`）两个早退**之后**、四行状态推进（`:228-231`）**之前**。这三条边界的顺序就是判定线⑤（不退化关 GI）与判定线④（历史不断裂）的代码形态：GI 关永远先返回，冻结分支根本走不到；冻结分支返回时不碰任何状态。

7. **消费二：合成端读哪张图**（`draw_frame.rs:304-308`）：
   ```rust
   let scgi_this_frame = scgi_consumer_enabled(
       gi.settings.scgi,
       gi_draw.as_ref().is_some_and(|draw| draw.upsample.is_some()),
       gate.frozen && gi.settings.enabled && gate.history_ready,
   );
   ```
   这个布尔最终写进帧 UBO 的 `frame.scgi.x`，`gbuffer_composite.wgsl:246` 读它决定用 `scgi_irradiance` 还是回退 IBL 基线。

8. **提交后发布**（`draw_frame.rs:557-568`）：冻结帧 `gi_draw = None` ⇒ `has_gi = false` ⇒ `mark_frame_submitted` 把 `submitted_gi` 抹成 `None`，且不执行 `gi.scgi.mark_written()`。前者是有意语义（没提交 GI 就不谎报），后者保持不变才让上一步能继续读到有效图。

### 两级账面表

| 级 | 内容 | 谁写 | 谁读 | 冻结时 |
|---|---|---|---|---|
| **门控状态** | `GiGateState`：`static_frames`/`frozen`/`frames_since_full`/`skipped_total`/`last_full_frame`/`prev_env`/`prev_light_writes` | `step_gi_gate` | 本帧消费 | 每帧推进（这是判定，不是产物） |
| **门控快照** | `GiGateSnapshot`：上面这些 + 五路布尔 + `converged`/`history_ready`/`debug_view` | `publish_gate` | ② 帧内消费 + BRP `gi_stats` | 每帧刷新 |
| 持久辐照度图 | `ScgiTargets.irradiance`（单缓冲 RGBA16F） | 全量帧的双边上采样 | 合成 pass | **内容不动，继续被读** |
| 场景账本 | `InstanceLedger.dirty`/`stats`/`model_dirty`/`lod_dirty` | 驻留与上传链 | 门控信号层 | 空（这正是冻结前提） |

## 四、冻结帧到底少做了什么

`GateFrameDraw` 整段不录（`render/frame/record_frame.rs:295` 的 `if let Some(gi)` 判空跳过），所以这 15 段一条不发：scrolling → eviction → defrag×N → alloc → emissive_build → light_sampling → estimation → bounce_alloc → spatial_filter → temporal_filter → screen_gather → denoise×N → upsample。末尾那条 `Handoff::ComputeFragmentRead` 屏障（`render/passes/gi/mod.rs:1202`）也不录。

**链外的东西照常**：光源分簇表由 compute 段每帧重建（与 GI 链无耦合），IBL 有自己的 `sky_hash` 脏判 + 0.1 s 节流。冻结只掐 GI 链本身，不碰别的。

## 五、失败与稳态路径

| 情形 | 门控行为 | 为什么这样设计 |
|---|---|---|
| **稳态静止** | 冻结，`skipped_total` 持续增长 | 收益路径 |
| **相机移动** | `camera_static=false` ⇒ `static_frames` 清零，不冻结 | 移动意味着屏幕空间施主全变，缓存不能复用 |
| **场景增删** | `scene_clean=false` ⇒ 清零 | 几何变了，patch 池要滚动 |
| **灯光改变** | `light_writes_total` 变化 ⇒ 清零 | 灯变了辐照度要重估 |
| **太阳方向微调** | `env_key` 按 bit 变 ⇒ 清零 | 宁可多跑一帧，不做容差 |
| **IBL 本帧重烘** | `env_bake=true` ⇒ 清零 | 环境光变了，旧辐照度过期 |
| **窗口 resize** | `scgi.initialized()` 被 `drop_targets` 置假 ⇒ `history_ready=false` ⇒ 立即解冻 | 图刚重建，内容是未定义的，不能读 |
| **打开 GI 调试视图** | `debug_view=true` ⇒ 不冻结（但**不清零**累计） | 调试视图要求每帧真跑；累计不清零是为了关掉视图能立刻恢复冻结 |
| **GI 总开关关闭** | 在门控判定**之前**就 `return Ok(None)` | 冻结分支不可达 ⇒ 不存在"冻结冒充关 GI" |
| **长冻结后恢复** | `frame_index` 没推进 ⇒ 恢复帧 `expected_frame` 恰等于缓冲里的旧帧戳 | 时域历史自然有效，不留鬼影 |
| **每 N 帧刷新** | `refresh_due` 让 `frozen` 为假一帧，跑全量后 `frames_since_full` 归零 | 防止冻结在陈旧帧（计划 §5 风险一的缓解） |

## 六、代码改动简要解析

`git show --stat 55cc384a0` 实数：**7 文件，+712 / −16**。

### 新增

**`render/passes/gi/mod.rs`（+545）** —— 门控的全部纯逻辑。取舍：把判定做成不依赖世界的纯函数，代价是要把五路信号显式打包成 `GiStaticSignals` 传参（多一个结构体），收益是 9 个单测可以不启动渲染器就跑，且能精确构造"只有某一路失效"的用例。环境指纹用 `f32::to_bits()` 逐位存，故意不做容差——容差会引入"差多少才算变"的模糊边界，而多跑一帧的成本远小于漏更新。

**`scene/mechanism/assets/instance_ledger.rs`（+33）** —— `is_quiescent` 与 `parity_dirty_pending`。取舍：没有把八个判据合成一个内部字段缓存，而是每次调用现算。理由是这些字段本来就在同一结构体里、现算只是几次比较，而缓存会引入"什么时候刷新缓存"的新状态。

**`render/resident/tables/surface_cache_table.rs`（+17）** —— 快照字段与两个方法。取舍：没有为门控新建 BRP 方法（计划边界要求不动 BRP 方法名），而是挂在 `gi_stats` 既有输出里。

### 扩展

**`driver/render_loop/prepare/gi.rs`（+32/−）** —— 冻结早退分支。取舍：**没有**复用 `!settings.enabled` 分支的写法。那两行 `local.was_enabled = false` 看着像"统一早退处理"，但会打断时域历史（判定线④），所以宁可多写一个分支并附注释说明为什么不复用。

**`driver/render_loop/draw_frame.rs`（+66/−）** —— 取样、组装、推进、发布，加 `scgi_consumer_enabled` 第三输入。取舍：`scgi_consumer_enabled` 改签名会同时打破一处既有源码扫描单测，所以同步把它从 4 条断言扩到 7 条（新增的三条把"GI 关时冻结位不能放行"钉死），而不是绕过签名。

**`remote/features/gi.rs`（+30）** —— `gi_stats` 的 `gate` 对象。取舍：解构元组从四元扩成五元（多一个 `tables.gate()`），而不是再查一次表。

**`render/mod.rs`（+5/−）** —— 只扩 `pub use`，无逻辑。

### 没有动的

任何 `.wgsl`、`TimestampPoint` 枚举家族、`GiSettings` 字段、BRP 既有方法名与字段语义、`ScgiTargets` 的分配逻辑。这些是计划 §2 边界，也是判定线⑥窄口验收的核对对象。
