# SCGI 静态收敛跳过流程（11.8 首版）

这篇导读讲清楚步骤 11.8 引入的「静态收敛跳过」机制：在不改动任何着色器和显存资源的前提下，渲染循环怎么判断画面已经彻底静下来、什么时候把整条 15 段 SCGI 计算链安全跳过，以及画面一旦重新动起来，为什么时域历史不会断裂或留下鬼影。验收数据与逐项检查见 [11.8.4-判定线核销.md](11.8.4-判定线核销.md)。

**核心判断：11.8 只在原有帧循环里插入了一个纯函数判断 `step_gi_gate`——当相机、场景物体、灯光、太阳环境和 IBL 重烘这五路信号连续静止满 32 帧后，渲染循环直接跳过全部 15 个 GI 计算 pass，让合成阶段继续读取持久化的辐照度贴图；同时冻结期间不推进 GI 帧号，保证解冻首帧时域历史无缝衔接。**

> **演进提示**：本文记录的是步骤 11.8 落地首版静态收敛跳过时的架构（11.8.6 后期还曾在此基础上探索过移动相机时只跑屏幕链的 `ScreenOnly` 方案）。后来在步骤 12.3 中，整个 SCGI 已经重写为 **SCGI v2**，彻底淘汰了较脆的旧 `ScreenOnly` 路径，改为「新槽与光照变化必估 + 稳态按步长轮转 + 24 帧真正收敛后安全冻结」的新调度体系，相关代码也已拆入 `render/passes/gi/config/gate.rs` 与 `passes/scheduler.rs`。想了解现行 GI 实现，请直接阅读 [SCGI 全局光照功能流程导读（SCGI v2）](../../12-架构解耦与体验性能优化/12.3-SCGI全量优化/SCGI全局光照功能流程导读.md)。

## 一、跳过判断夹在渲染流程的哪一层

![SCGI 按画面变化分档调度与静止冻结门控](../_assets/scgi-static-skip-gate.png)

11.8 没有新增任何 GPU 显存缓冲、没有改一行 WGSL 着色器，也没有扩充 `TimestampPoint` 计时点。它只是在既有的一帧流程里加了一道“本帧要不要录 GI 计算链”的判断，分成五层协作：

| 层级 | 负责的内容 | 11.8 时期位置 |
| --- | --- | --- |
| **信号层** | 采集五路“场景静没静”的信号：相机、场景对象账本、点光/聚光灯、太阳环境、IBL 重烘 | 直接从现成 CPU 字段读取，零额外 GPU 回读 |
| **判断层（新增）** | `step_gi_gate` 纯函数：综合五路信号、累计静止帧数、收敛状态，输出本帧是否冻结 | `render/passes/gi/mod.rs`（现为 `gi/config/gate.rs`） |
| **状态承载层** | `GiGateState` 保存在 `GiFrameLocal`（Bevy 的 `Local<_>` 系统局部状态，不放进全局 `World`） | `driver/render_loop/prepare/gi.rs` |
| **状态发布层（新增）** | 每帧把快照写进 `SurfaceCacheTable.gate`，作为 BRP 远程接口查询的唯一入口 | `render/resident/tables/surface_cache_table.rs`（现为 `gi/resources/table.rs`） |
| **消费层** | ① `prepare_gi` 决定要不要提前跳过录制 ② `scgi_consumer_enabled` 决定合成阶段要不要继续读旧图 | `prepare/gi.rs` 与 `draw_frame.rs` |

这里有两处很关键的设计取舍：

- **把判断逻辑做成纯函数**：`step_gi_gate` 不依赖 Bevy 世界、也不直接读环境变量，连环境变量解析也拆成了纯函数 `parse_gate_config`（只留一个薄壳 `gi_gate_config()` 读进程环境）。这样做可以直接写 9 个单元测试，在并行跑测试时不互相污染环境变量，精准覆盖每一路信号的失效边界。
- **把快照挂在 `SurfaceCacheTable` 上，不另建新资源**：因为 BRP 远程接口只能读取全局 `Res`，读不到系统的 `Local<_>` 局部状态；为了能远程观测冻结状态又不额外造新资源，干脆把快照字段挂在本来就在 `gi_stats` 读取路径上的 `SurfaceCacheTable` 里。

## 二、11.8 改动的 7 个文件分工

| 文件（11.8 时期路径） | 一句话职责 |
| --- | --- |
| `render/passes/gi/mod.rs` | 跳过判断的全部纯逻辑：常量、配置解析、环境指纹、信号结构、状态机迁移、快照结构与 9 个单元测试 |
| `driver/render_loop/prepare/gi.rs` | `GiFrameLocal` 新增状态字段；`prepare_gi` 新增冻结判断参数与冻结提前返回分支 |
| `driver/render_loop/draw_frame.rs` | 每帧采集五路信号、推进状态机、发布快照；给 `scgi_consumer_enabled` 增加冻结复用输入 |
| `scene/mechanism/assets/instance_ledger.rs` | 新增两个只读检查方法：`is_quiescent`（场景是否静止）和 `parity_dirty_pending`（奇偶脏集里还有没有未同步变化） |
| `render/resident/tables/surface_cache_table.rs` | 承载观测快照：新增 `gate` 字段以及 `gate()`、`publish_gate()` 访问方法 |
| `remote/features/gi.rs` | `gi_stats` 返回结果里新增 `gate` 对象（包含 16 个只读字段） |
| `render/mod.rs` | 仅补充 `pub use` 导出清单 |

## 三、一帧之内的完整走读（以静止 Sponza 为例）

假设现在运行 Sponza 场景，相机纹丝不动，场景对象账本也已全部同步清空。这一帧按下面 8 步走完：

1. **帧首抢先采样场景脏状态（顺序绝对不能颠倒）**：

   ```rust
   let ledger_quiescent = scene.ledger.is_quiescent();
   let parity_pending   = scene.ledger.parity_dirty_pending();
   ```

   这两行**必须**放在紧接着的 `ParityDirty::take(&mut scene.ledger, slot)` 之前。因为 `take` 会把本帧的 `model_dirty` 和 `lod_dirty` 两个奇偶脏集合取走清空；如果挪到 `take` 后面再问，永远会误以为“场景没变化”，那是一个只在物体移动时才会悄悄漏更新的隐蔽 Bug。

2. **组装五路静止信号**：
   - `scene_clean = ledger_quiescent && !parity_pending`：两个条件缺一不可，前者覆盖常规增删和计数，后者覆盖刚被取走的奇偶变换脏集。
   - `light_writes_total`：点光/聚光灯脏行的累计写入次数，交给状态机对比上一帧是否增加。
   - `env_key`：方向光方向、光色与环境光按浮点数原始比特位（`f32::to_bits()`）拼成的精确指纹。
   - `env_bake = !ibl_plan.is_empty()`：本帧是否触发了 IBL 环境贴图重烘。

3. **提取局部值再推进状态机**：

   ```rust
   let camera_static = view.view_proj == gi_local.prev_view_proj && gi_local.was_enabled;
   let history_ready = gi_local.was_enabled && gi.scgi.initialized();
   let frame_index   = gi_local.frame_index;
   let gate = step_gi_gate(
       &mut gi_local.gate,
       gate_config,
       gate_signals,
       camera_static,
       history_ready,
       debug_view,
       frame_index,
   );
   ```

   先把这三个字段拷成局部变量，是为了满足 Rust 借用检查器的要求：`step_gi_gate` 需要可变借用 `gi_local.gate`，如果在参数列表里同时读取同一个结构体 `gi_local` 的其他字段，编译会直接报 `E0502` 冲突。

4. **状态机内部判定**：只有五路信号全部静止时，`static_frames` 才加 1，只要任意一路有变动就立即清零。当连续静止帧数达到阈值 `STATIC_FRAMES_TO_FREEZE`（32 帧）时标记为 `converged`（已收敛）。在此基础上，如果同时满足 `history_ready && !debug_view && !refresh_due`，就进入冻结状态 `frozen = true`。冻结期间累计 `frames_since_full += 1` 和 `skipped_total += 1`；只有真正执行了全量 GI 帧，才把 `frames_since_full` 归零并记录 `last_full_frame = frame_index`。

5. **发布快照**：调用 `gi.tables.publish_gate(gate)`，把最新状态保存下来，既给本帧后面的分支消费，也直接作为 BRP `gi_stats.gate` 的读数来源。

6. **消费点一：`prepare_gi` 冻结提前返回**：

   ```rust
   if gate.frozen {
       return Ok(None);
   }
   ```

   这个提前返回的位置非常讲究：它排在 `!settings.enabled`（GI 总开关关闭）和“当前无相机”两个早退分支**之后**，又排在推进 `frame_index` 等四行状态更新**之前**。这样一来，关闭 GI 时根本走不到冻结分支（绝不会把关 GI 误算成冻结），而冻结返回时又不碰任何时域状态（保证历史不断裂）。

7. **消费点二：告诉合成阶段继续读旧辐照度图**：

   ```rust
   let scgi_this_frame = scgi_consumer_enabled(
       gi.settings.scgi,
       gi_draw.as_ref().is_some_and(|draw| draw.upsample.is_some()),
       gate.frozen && gi.settings.enabled && gate.history_ready,
   );
   ```

   最终得到的布尔值写进帧常量 `frame.scgi.x`，延迟合成着色器 `gbuffer_composite.wgsl` 读到它为真，就会继续使用显存里保留的 `scgi_irradiance` 贴图，而不是退回纯 IBL 基线。

8. **提交后保持贴图新鲜标记**：冻结帧里 `gi_draw` 是 `None`，所以提交后 `mark_frame_submitted` 会把 `submitted_gi` 记为 `None`（不谎报本帧提交了 GI），同时**不去改写** `gi.scgi.mark_written()`，这样下一帧的合成阶段依然能安全读取那张持久辐照度贴图。

### 关键状态与显存资源归属

| 数据项 | 保存内容 | 谁来写 | 谁来读 | 冻结帧里的表现 |
| --- | --- | --- | --- | --- |
| 跳过判断状态（`GiGateState`） | `static_frames`、`frozen`、`frames_since_full`、`skipped_total`、`last_full_frame`、`prev_env`、`prev_light_writes` | `step_gi_gate` | 本帧消费分支 | 每帧照常推进计数 |
| 观测快照（`GiGateSnapshot`） | 上述计数 + 五路静止布尔 + `converged` / `history_ready` / `debug_view` | `publish_gate` | 帧内消费 + BRP `gi_stats` | 每帧刷新 |
| 持久辐照度贴图（`ScgiTargets.irradiance`） | 单缓冲 `RGBA16F` 全分辨率间接光结果 | 全量 GI 帧的双边上采样 | 延迟合成 pass | **内容保持不变，继续被合成读取** |
| 场景对象账本（`InstanceLedger`） | `dirty`、`stats`、`model_dirty`、`lod_dirty` | 资源驻留与上传链 | 信号层只读查询 | 为空（这正是允许冻结的前提） |

## 四、冻结帧到底省掉了哪些 GPU 工作

进入冻结帧后，`prepare_gi` 返回 `None`，`record_frame.rs` 里的 `if let Some(gi)` 整块跳过，下面这 **15 个 GI 计算步骤一条都不录制**：

`scrolling` → `eviction` → `defrag × N` → `patch_alloc` → `emissive_build` → `light_sampling` → `estimation` → `bounce_alloc` → `spatial_filter` → `temporal_filter` → `screen_gather` → `denoise × N` → `upsample`

连带着末尾那道给合成准备的 `Handoff::ComputeFragmentRead` 屏障也一并省掉。

而 GI 链条之外的模块不受任何影响：光源分簇表每帧照常重建，IBL 环境贴图沿用它自己的 `sky_hash` 脏检查与 0.1 s 节流。冻结只掐掉 GI 链本身，不波及其他管线。

## 五、各种变化与异常情况怎么处理

| 场景情况 | 状态机的处理方式 | 背后的原因 |
| --- | --- | --- |
| **持续静止** | 保持冻结，`skipped_total` 持续累加 | 主要的省电和提帧路径 |
| **相机移动** | `camera_static = false`，`static_frames` 立即清零并解冻 | 视角一变，屏幕空间像素对应的世界表面就变了，旧辐照度图不能继续直接复用 |
| **场景增删或移动物体** | `scene_clean = false`，清零并解冻 | 场景几何变了，世界空间表面缓存需要重新滚动和分配 |
| **点光/聚光灯变动** | `light_writes_total` 变化，清零并解冻 | 局部光源改变后必须重新估计间接光 |
| **太阳方向哪怕微调一点** | `env_key` 按比特位对比变化，立即清零 | 故意不设浮点容差——多跑一帧的代价远小于漏更新造成的画面发旧 |
| **IBL 本帧重烘** | `env_bake = true`，清零并解冻 | 天空环境光已变，旧辐照度随之过期 |
| **窗口 resize** | `drop_targets` 把 `scgi.initialized()` 置为 `false`，`history_ready = false` 立即解冻 | 贴图刚重建出来内容未定义，绝对不能拿来复用 |
| **打开 GI 调试视图** | `debug_view = true`，暂停冻结，但**不清零** `static_frames` | 调试视图需要每帧实时刷新；保留累计帧数，是为了关掉调试视图后能瞬间恢复冻结 |
| **关闭 GI 总开关** | 在冻结判断之前就已 `return Ok(None)` | 冻结逻辑根本走不到，彻底避免“冻结状态冒充关闭 GI” |
| **长冻结后突然移动** | 冻结期间 `frame_index` 没递增，恢复帧算出的 `expected_frame` 正好等于缓冲里的旧帧戳 | 时域历史依然对得上号，画面不会闪一下或留鬼影 |
| **达到周期刷新间隔** | `refresh_due = true` 让 `frozen` 临时变假 1 帧，跑完一帧全量后 `frames_since_full` 归零 | 防止长期冻结停在稍有偏差的陈旧帧上 |

## 六、11.8 代码改动汇总

按 `git show --stat 55cc384a0` 统计，本次核心提交共改动 **7 个文件，+712 / −16 行**：

- **`render/passes/gi/mod.rs`（+545 行）**：全部纯判断逻辑。把五路信号打包成 `GiStaticSignals` 结构体传参虽然多了一个类型，但换来 9 个不依赖渲染器启动即可运行的单元测试，能精准测试每一路单独失效；环境指纹故意用 `f32::to_bits()` 逐位比对而不设容差，消除模糊边界。
- **`scene/mechanism/assets/instance_ledger.rs`（+33 行）**：新增 `is_quiescent` 与 `parity_dirty_pending`。没有额外缓存布尔标志，而是每次现算几个字段比较，避免引入“缓存何时过期”的新状态。
- **`render/resident/tables/surface_cache_table.rs`（+17 行）**：新增快照字段与读写方法，复用既有 `gi_stats` 而不新增 BRP 方法名。
- **`driver/render_loop/prepare/gi.rs`（+32 行）**：新增冻结提前返回分支。刻意**没有**复用 `!settings.enabled` 的分支逻辑，因为那边会把 `local.was_enabled` 置为 `false`，一旦复用就会打断时域历史。
- **`driver/render_loop/draw_frame.rs`（+66 行）**：接入采样、推进与快照发布，并给 `scgi_consumer_enabled` 增加第三参数，同时把相关的源码检查单元测试从 4 条断言扩到 7 条，确保 GI 关闭时冻结位绝对无法放行。
- **`remote/features/gi.rs`（+30 行）**：`gi_stats` 顺带解构取出 `tables.gate()` 输出 16 个只读观测字段。
- **`render/mod.rs`（+5 行）**：仅补充导出项，无逻辑变更。

**明确未改动的部分**：所有 `.wgsl` 着色器、`TimestampPoint` 枚举、`GiSettings` 字段、既有 BRP 方法名与字段语义，以及 `ScgiTargets` 显存分配逻辑均保持原样。
