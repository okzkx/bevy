# 施工计划：Console 输出整理（11.11）

**状态：✅ 收官（2026-12-10，分支 `goal/11.11`，判定线 7/7 通过；施工记录见 11.11.1～11.11.4）**。任务面板见 [段 README](README.md)。

**一句话说明**：本段盘点并统一 `ash_renderer` 运行期的 console 日志——级别校准、领域前缀、一次性/节流与 `RUST_LOG` 过滤契约，让输出可读、可 grep、关键诊断不丢；本段不改错误处理语义与退出路径、不改渲染行为/BRP/面板，不新增日志后端或依赖，也不做面板内的 Console 查看页。

---

## 1. 背景与已核实事实

### 1.1 用户口径

- 2026-12-10 用户以 `$doc-plan-register 11.11 Console 输出整理` 立案。
- 现状：`cargo run` 时 console 由 Bevy `LogPlugin` 与本仓 167 处日志宏组成，没有统一的格式/级别约定；11.2、11.6 的边界都明确“日志文案不改”，日志整理因此一直悬空。

### 1.2 日志栈（已核实）

- 宿主 `main.rs` 使用 `DefaultPlugins`，未 `disable::<LogPlugin>`；`LogPlugin` 默认 `level = INFO`，`DEFAULT_FILTER = "wgpu=error,naga=warn,…"` 并接受 `RUST_LOG` 覆盖（`crates/bevy_log/src/lib.rs:277-295`，`EnvFilter::DEFAULT_ENV` 在 `build_filter_layer`，同文件 `:422` 起）。
- 日志宏来自 `bevy::log`（`info!/warn!/error!/debug!`），默认经 tracing 的 fmt 层输出到 stderr；本仓没有自己的 subscriber 初始化。
- 已有三个局部日志件：`OnceLog`（`ash_renderer/src/common/error_syntax.rs:79-82`，一次性去重）、`OverlayLogState`（`ash_renderer/src/overlay/framework/paint.rs:150`）、`FrameLogs`（`ash_renderer/src/driver/diagnostics/frame_logs.rs:10`）——说明“去重/限频”有先例，但没有成文契约。

### 1.3 现状盘点（2026-12-10 grep）

- 总数 167：`info!` 111、`warn!` 51、`error!` 3、`debug!` 2、`trace!` 0。
- 高密度文件：`overlay/framework/paint.rs` 11、`scene/content/camera.rs` 10、`render/core/device/context/init.rs` 10、`render/resident/assets/mesh_convert.rs` 7、`scene/content/world_asset.rs` 6、`scene/mechanism/assets/asset_events.rs` 5。
- 待施工首日实测确认的噪声候选：启动期第三方输出（wgpu/naga/validation）；多次场景加载重复同一段 info；级别边界不齐（如验证层缺失打 `error!`，`init.rs:88`）；无领域前缀，grep 只能靠中文子串。
- **2026-12-10 实测确认**（默认档 20 s，详见 [11.11.1 日志盘点](11.11.1-日志盘点.md)）：880 行、100% INFO、0 warn/error；90% 为加载期逐资产明细（buffer 332 / 贴图 92 / BLAS 103 / 账本 103）、图集换代 58 行与 collect 单条内嵌 103 行；加载完成后零新增 INFO；`RUST_LOG=off` 静默；验证层缺失确为 error 错级。据此把"合并重复加载 info"收敛为"汇总逐资产明细 + collect 明细降 debug"。
- 既有约束：11.2 只改注释、不改日志字符串（路线图步骤 11 边界）；11.6 不改日志与错误字符串；《[System错误处理规范](../../../../rules/System错误处理规范.md)》要求错误点不打 log、由 handler 单点打（`:9`），本段不得把日志加回错误点。

### 1.4 目标

让一条 console 日志能回答“哪个领域、什么级别、是否一次性、怎么过滤”，同时不牺牲关键诊断。

## 2. 交付范围

1. **日志契约**（写入施工记录，后续新日志照此写）：领域前缀（如 `[asset]`、`[swapchain]`、`[scene]`）、级别语义（info=生命周期/一次性事实；warn=可恢复异常；error=需人工介入/致命前置；debug=高频细节）、一次性与节流规则。
2. **全量盘点表**（`11.11.1-日志盘点.md`）：167 处逐条给 文件:行 / 现级别 / 频率（启动一次、每次加载、每帧、事件触发）/ 建议动作（保留、降 debug、合并、改前缀、补上下文）。✅ 2026-12-10 已产出：[11.11.1 日志盘点](11.11.1-日志盘点.md)；默认档实测 880 行（100% INFO）、`RUST_LOG=off` 0 字节、167 处全覆盖。
3. **级别与去噪**：每帧/周期性日志降 `debug!` 或按 `OnceLog`/`FrameLogs` 节流；重复的加载期 info 合并为汇总行；error 只留给真正需要人工介入的点。
4. **文案与前缀统一**：保留中文可读句子，前加领域前缀与关键键值；错误日志带实体/资源标识；不把日志改成英文电报体。
5. **过滤契约**：文档化 `RUST_LOG` 用法（如 `RUST_LOG=ash_renderer=debug`），确认默认 filter 不遮蔽 wgpu 错误；是否调整默认 filter 见 D3。
6. **可观测性清单**（判定线对照用）：启动链、swapchain 重建、资产失败、GI 门控、场景切换、Tier 错误各至少保留一条可定位日志。

## 3. 实现草案

- 先盘点后动刀：11.11.1 产出表，11.11.2 按表批量改级别/文案，11.11.3 汇总/节流，11.11.4 核销。
- 前缀实现两条路（D2）：A. 原地在文案前加 `[领域] `（零新代码）；B. 在 `common` 加 `log_scope!`/`LogScope` helper 统一前缀（新公共件，需评审）。默认 A，除非盘点发现重复模板 ≥10 处。
- 节流复用现有 `OnceLog`/`OverlayLogState`/`FrameLogs`，不新建第二套去重器。
- 每帧日志改 `debug!` 后，默认 `INFO` 过滤下静默；需要时 `RUST_LOG=ash_renderer=debug` 打开。
- 对照法：`cargo run 2> console_before.txt` 与改后 `2> console_after.txt` 逐段对照（临时文件落 `ash_renderer/.temp/11.11/`，遵守《[临时文件与工具脚本存放](../../../../rules/临时文件与工具脚本存放.md)》）。

## 4. 判定线草案

1. `cargo test -p ash_renderer --lib` 全过、`cargo clippy -p ash_renderer` 零新增 warning。
2. 启动到进入场景的 console 行数与内容对照表：关键事件（设备/交换链/验证层/场景加载/资产失败）不丢，重复行有合并。
3. 稳态 60 帧内 console 不新增 `INFO` 行（无每帧刷屏）；`RUST_LOG=ash_renderer=debug` 时能看到被降级的细节。
4. 故障路径演练（资产失败/验证层缺失/swapchain 重建之一）仍有一条可 grep 的 warn/error，且退出码与 Tier 分流不变。
5. 167 处盘点表全部有处置结论（保留/降级/合并/改写），无遗漏；文案无乱码。
6. 领域前缀在 `cargo run 2>&1 | grep '\[领域\]'` 下可枚举；默认 filter 下 wgpu/naga 错误仍可见。
7. `RUST_LOG=off` 时 console 静默，Tier 错误仍按既有路径上报/退出。

## 5. 待钉明（已拍板，2026-12-10）

- D1 范围确认：✅ 维持“终端 console 日志输出”；面板 Console 查看页另立 UI 段。
- D2 前缀实现：✅ 采纳 11.11.1 建议——不给 167 处全量加 `[域]`、不做 `log_scope!` helper，靠模块 target 过滤；仅给跨模块里程碑与汇总行加 6 个短标签（`[startup]/[scene]/[load]/[asset]/[ui]/[exit]`）。
- D3 默认 filter：✅ 维持 `LogPlugin` 默认 `INFO` 与 `DEFAULT_FILTER` 不动。
- D4 落文件：✅ 维持不做。
- D5 隐藏 release console 窗口：✅ 维持不改。

## 6. 边界

- 不改错误处理语义、Tier 分流、退出码与 `fatal_gate`；不在错误点新增 log（单点原则）。
- 不改渲染行为、BRP 方法/字段、面板 UI、资产与调度逻辑；日志改动不影响判定线以外行为。
- 不新增日志后端/依赖（tracing-subscriber 已随 bevy）、不做日志文件轮转、不接管面板 Console 页。
- 不改 11.2 已定稿的注释、11.6 已定稿的文件名；只动运行时输出字符串与级别。

## 7. 依赖与顺序

- 前置：无硬依赖；与 11.10 无文件冲突（可并行）。11.2/11.6 已收官，本段可直接开工。
- 开工先读：`main.rs`、`crates/bevy_log/src/lib.rs`（filter 语义）、`common/error_syntax.rs`（OnceLog）、`driver/diagnostics/frame_logs.rs`（FrameLogs）。
- 流程：立案（本文件）→ 11.11.1 盘点 → 11.11.2 改级别/文案 → 11.11.3 节流/前缀 → 11.11.4 判定线核销 → 段 README 收官。
