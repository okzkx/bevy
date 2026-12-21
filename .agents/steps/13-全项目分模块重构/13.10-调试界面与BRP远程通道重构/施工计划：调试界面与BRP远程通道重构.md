# 施工计划：调试界面与 BRP 远程通道重构

> 所属步骤：[步骤 13：全项目分模块重构](../README.md) ｜ 段入口：[13.10 README](README.md) ｜ 总纲：[施工计划：全项目分模块重构总纲](../施工计划：全项目分模块重构总纲.md)
> 状态：⬜ 已立案（2026-12-15，纯文档，零代码改动）

**一句话说明**：本计划规划把 egui 调试界面 `overlay/`（27 文件）与 BRP 远程通道 `remote/`（35 文件）全面收口至已重构好的唯一控制面与唯一参数真源——逐一根治 `overlay/` 的 **B1～B6** 六项真实缺陷、拆解 788 行 `tool_window/mod.rs` 与 742 行 `entity_tree.rs` 并令 16 工具页零漂移对齐 `*_PARAM_RANGES`，同时在保证 **93 个 BRP 方法 100% 向后兼容**的前提下消除 `remote/` 的 3 处非原子写与 `perf_stats` 37× 克隆/78× 排序性能炸弹、把 `features/{grading,render_settings}` 与 `ring_census` 瘦身为纯 JSON 薄壳并彻底删除 `remote/common/readback.rs`；本段明确排除 F22（IME/剪贴板/光标）。

---

## 1. 覆盖范围与现役问题实证

覆盖目标：`src/overlay/`（27 文件）与 `src/remote/`（35 文件），共 62 个 `.rs` 文件（详细审计见[全量源码诊断报告 §3.10](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)）。

### 1.1 `overlay/` 现役问题（B1～B6 + 超大文件 + 漂移）
- **B1（TOD 滑杆量纲与边界错）**：TOD 调色页滑杆范围未对齐绝对 K 与 `-90..=90` 太阳仰角，缺少关键帧仰角单调保护与 `mood_gate` `low <= high` 约束。
- **B2（静止页每帧强重跑死循环）**：`light_gizmo_changed()` 触发条件误判，导致用户停留在 `Camera` 或 `DirectLight` 工具页时，哪怕完全不动鼠标也在每帧强制触发 egui 整窗重跑（彻底破坏 0.5s 静止低开销节拍）。
- **B3（用户贴图释放顺序错位与空帧重复分配）**：`paint.rs` 未对 `user_sets` 去重，且在绘制前提前执行 `user_frees` 导致正在绘制的缩略图被提前释放；未缓存扁平化 `UiStream` 与 `slot_gen`，静止帧仍重复分配拼接顶点。
- **B4（`frame_stats` 样本数恒 3）**：统计页把样本数写死或取错成固定 `3` 而非真实 `perf.len()`。
- **B5（`ColorPage` 在 `Update` 阶段阻塞 GPU）**：`ColorPage` 在 ECS `Update` 直接触发同步 `OneShotReadback` 阻塞主线程，且单帧抓拍显示未接通。
- **B6（`entity_tree` 性能与 BCn 负缓存穿透）**：即使实体树页面完全隐藏或未激活，独占系统 `collect_selected_details` 仍每帧抢占世界；缩略图缓存用 `cache.0.get(&id).cloned().flatten()` 把 `Some(None)` 负缓存当作未命中，导致不可解码 BCn 纹理每帧反复重试。
- **输入与死代码**：`egui_input.rs` 把扩展鼠标键全折叠丢失（[待修复清单 §3.4](../../待修复清单/待修复清单.md)）、缺少控制字符过滤；`publish_pointer_capture` 与 `run_egui_pass` 执行序未显式约束且漏检 `ctx.is_using_pointer()`；死函数 `PassGate::panel_layers`。
- **超大文件与 16 页漂移**：`tool_window/mod.rs`（788L）、`entity_tree.rs`（742L）过于臃肿；16 个工具页散落手写滑杆边界与 BRP 漂移（`sky.rs` 缺 `custom_parser`、`shading.rs` 漏 3 个 `RenderMode`、`PostPage`/`ColorPage` 两处重复 tonemap 控件、`PipelinePage` Gi 开关联动遗漏 Ibl、20 处步号/过时注释及界面残留 `10.1`/`10.2` 文案）；`overlay/mod.rs` 导出过多内部类型。

### 1.2 `remote/` 现役问题（93 方法须 100% 兼容）
- **3 处非原子部分写与 NaN 绕过**：`color_grading_set`、`bloom_set`、`exposure_set` 边校验边修改字段，中段失败留下半改脏态；TOD 参数漏检 `is_finite()` 可被 `NaN` 绕过；`bloom_set` 漏回显 `current.tonemap_strength`。
- **`perf_stats` 与 `monitor_stats` 性能炸弹**：单次调用 `perf_stats` 竟然执行 **37 次全量快照深拷贝（~12.7 MB）+ 78 次全量排序**！`monitor_stats:39` 也执行整历史深拷贝。
- **厚壳违规穿透**：`features/{grading,render_settings}.rs` 膨胀至 567 行直接写校验与改状态；`census/ring_census.rs`（354L）直接穿透 `remote/common/readback.rs` 读取底层 GPU 缓冲并硬编码 **28 处私有字节偏移**；`cull`/`lod`/`shadow`/`transparent`/`gi_dump` 仍有少量越界逻辑未归位各自 `render` port；`frame_dump.rs:66` 含生产 `.expect()`；5 处重复 `InstanceLedger`+`MeshPool` 遍历循环；`residency`/`gap` 与 `edit/{scene,mouse,assets,objects,generate,shapes}` 滞留大量 `scene` 机制代码且多处重复解析 `AssetPath`；`remote/mod.rs:43` 含死文档链接与 6 处过时注释。

---

## 2. 目标模块与目录结构

- `src/overlay/`：
  - `mod.rs`：仅 `OverlayPlugin` 保持 `pub`，其余内部模块 `pub(crate)`。
  - `tool_window/{mod,nav,window_state,chrome,params,common}.rs`（788L 拆 6 文件）
  - `pages/entity_tree/{mod,tree_state,details,thumbnails,inspector}.rs`（742L 拆 5 文件）
  - `pages/color/{mod,scope_plots,grading}.rs`（拆 3 文件）
  - `widgets/{axis_gizmo_settings,load_activity}.rs`（拆 2 文件）
  - 全部 16 个页面统一从 `render::passes::*::*_PARAM_RANGES` 读取滑杆范围与步进（零本地魔数）。
- `src/remote/`：
  - **删除 `remote/common/readback.rs`**（整个 `remote/` 彻底失去裸 GPU 回读入口）。
  - `render/resident/tables/ring_census_port.rs`（新增，复用 `13.2` `instance_records::decode_*`，`remote/census/ring_census.rs` 瘦身至 ~75L 纯 JSON 序列化壳）。
  - `scene/mechanism/assets/instance_snapshot.rs`（承接 5 处重复 `InstanceLedger`+`MeshPool` 查询循环与 `residency`/`gap` 端口）。
  - `remote/features/{grading,render_settings}.rs`（567L → ~85L，直接委派 `13.7` `passes/post/port/`）。
  - `remote/mod.rs`：修复 `:43` 死链，93 个 BRP 方法按职责域清晰分组注册。

---

## 3. 分任务施工拆解

### `13.10.1` 根治 `overlay/` B1～B6 六大缺陷与输入/节拍问题
1. **B1**：对齐 `tod_grade` 统一后的绝对 K 滑杆与 `-90..=90` 仰角范围，加入关键帧仰角单调递增守卫与 `mood_gate` `low <= high` 约束。
2. **B2**：删除失效的 `light_gizmo_changed()`，让 `Camera` 与 `DirectLight` 页恢复按需/0.5s 节拍，彻底终结空闲死循环重跑。
3. **B3**：在 `overlay/framework/paint.rs` 对 `user_sets` 去重、把 `user_frees` 延迟到当前帧绘制完成后执行（借用 `13.7` `OverlayGpu` 生命周期），并按 `slot_gen` 缓存扁平化 `UiStream` 实现静止帧零分配。
4. **B4**：修正 `frame_stats` 样本数显示为真实 `perf.len()`（取代恒 `3`）。
5. **B5**：从 `ColorPage` `Update` 移除同步 `OneShotReadback`，改由 `driver` `Last` 阶段的 `refresh_color_scope_snapshot`（`13.9`）异步更新缓存资源，并在 `ColorPage` 接通单帧抓拍数据显示。
6. **B6**：为独占系统 `collect_selected_details` 加上 `run_if` 门控（实体树页隐藏或未激活时不执行）；改 `cache.0.get(&id)` 区分 `None`（未缓存）与 `Some(None)`（负缓存命中），根除不可解码 BCn 纹理每帧重试。
7. **输入与排序**：修复 `egui_input.rs` 扩展鼠标键映射 `Back => Extra1` / `Forward => Extra2` / `Other => None`（正式核销[待修复清单 §3.4](../../待修复清单/待修复清单.md)）并过滤控制字符；显式排序 `publish_pointer_capture` 在 `run_egui_pass` 之后并补 `ctx.is_using_pointer()`；删除死代码 `PassGate::panel_layers`。

### `13.10.2` 拆解 `overlay/` 超大文件、16 页全对齐 `*_PARAM_RANGES` 并收窄门面
1. 拆分 `tool_window/mod.rs`（788L → 6 文件）、`entity_tree.rs`（742L → 5 文件）、`color/`（3 文件）与 `widgets/`（2 文件），每个文件 `< 350` 行。
2. 逐页核查全部 16 个工具页：全部改引用 `SKY_PARAM_RANGES`/`SSR_PARAM_RANGES`/`SSAO_PARAM_RANGES`/`POST_PARAM_RANGES` 等唯一真源；补齐 `sky.rs` 缺失的 `custom_parser`；在 `shading.rs` 补全遗漏的 3 个 `RenderMode` 枚举项；统一 `PostPage`/`ColorPage` 重复的 tonemap 控件；对齐 `PipelinePage` Gi→Ibl 联动开关；清零 20 处过时/步号注释及界面文案里的 `10.1`/`10.2` 施工编号；收窄 `overlay/mod.rs` 仅 `OverlayPlugin` 为 `pub`。

### `13.10.3` 修复 `remote/` 非原子写与 `perf_stats` 性能炸弹并全面对接 `render` 新控制面
1. 全面将 `features/{grading,render_settings}.rs`（567L → ~85L）切换调用 `13.7` `passes/post/port/`，一次性根治 `color_grading_set`/`bloom_set`/`exposure_set` 3 处非原子部分写、`NaN` TOD 绕过与 `bloom_set.current.tonemap_strength` 漏回显，并保持 100% JSON 向后兼容。
2. 在 `PerfLedger` 暴露 `pub const CAPACITY`、`latest()` 与按列一次计算的 `percentiles(...)` 方法，重写 `remote/features/perf.rs` 与 `monitor.rs`：彻底消除 `perf_stats` 单次调用的 **37× 全量快照克隆 + 78× 排序**与 `monitor_stats:39` 全拷贝。
3. 新增 `render/resident/tables/ring_census_port.rs` 消费 `13.2` `instance_records::decode_*`，将 `remote/census/ring_census.rs` 从 354L 瘦身至 ~75L 纯 JSON 壳，并**删除 `remote/common/readback.rs`**；顺手将 `cull`/`lod`/`shadow`/`transparent`/`gi_dump` 中残余的 GPU 逻辑全部收敛进对应 `render` port。

### `13.10.4` 收敛 `remote/edit/` 与 `scene` 边界、清 `frame_dump` `.expect()` 与断链清理
1. 把 `remote/` 内 5 处重复的 `InstanceLedger`+`MeshPool` 查询循环统一收口到 `scene/mechanism/assets/instance_snapshot.rs`；把 `residency`/`gap` 查询与命令下沉到 `scene` 端口。
2. 将 `remote/capture/frame_dump.rs:66` 改调 `13.1` `common::ppm` 彻底清零生产 `.expect()`。
3. 把 `remote/edit/{scene,mouse,assets,objects,generate,shapes}` 中滞留的场景实体构造/变换/资产解析逻辑下沉至 `scene/mechanism/{editing,generation}`，统一封装 `AssetPath::try_parse`。
4. 修复 `remote/mod.rs:43` 死文档链接（更新指向现存笔记或移除失效锚点），清理 6 处过时注释，并将 93 个 BRP 方法按职责域分组注册提升可读性。

---

## 4. 判定线草案

1. **93 个 BRP 方法全兼容**：执行全套 BRP 契约对比测试（对照 `13.0` 基线方法清单与字段 schema），93 项全部 100% 通过。
2. **静态架构铁律**：
   - `remote/common/readback.rs` 已删除；`remote/` 静态 grep 零 `readback_buffer`/`HostRead`/硬编码偏移/`ash::vk`；
   - `overlay/mod.rs` 仅 `OverlayPlugin` 为 `pub`；16 页无重复参数常量定义；
   - `overlay/` 与 `remote/` 零生产 `.expect()`/`unwrap()`/`panic!()`。
3. **B1～B6 实测闭环**：
   - 切至 `Camera`/`DirectLight` 页静置，日志/帧迹确认 egui 重建恢复 0.5s 节拍而非每帧重跑；
   - `ColorPage` 打开期间帧率平稳、零 `Update` 同步回读卡顿、单帧抓拍正常；
   - `frame_stats` 样本数显示等于 `perf.len()`；
   - 实体树页关闭时 `collect_selected_details` 零执行，切换含 BCn 材质的节点无重复解码日志；
   - `perf_stats` 单次 BRP 响应耗时较 `13.0` 基线显著下降。
4. `cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿，Validation Layer + SyncVal 零 VUID。

---

## 5. 边界（本段明确不做）

- 明确排除 F22（IME、剪贴板、系统光标切换）。
- 不删减、不改名既有 93 个 BRP 方法与 16 个工具页既有功能。
- 不更改 `passes/gi` 与 `passes/shadow` 内部逻辑（残余静态卫生留在 `13.11` 收口）。

---

## 6. 待拍板点

- 关联 [总纲 D5](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认)：确认 F22 明确排除、§3.4 `egui_input` 扩展鼠标键映射在本段闭环。

---

## 7. 风险与回退

- **风险**：重构 93 个 BRP 方法背后的 15+ 个 `remote/` handler 时，个别旧脚本可能依赖非文档化的字段拼写或错误文案。
- **应对**：对照 `13.0` 冻结的 93 项 BRP JSON 响应样例逐项跑自动化 schema diff，任何字段名、数值类型或错误码变更立即拦截修正。
- **回退**：`overlay` B1～B6 修复 / `overlay` 拆文件与 16 页对齐 / `remote` 性能与 `render` 端口收口 / `remote/edit` 下沉与删 `readback.rs` 分为 4 笔独立提交，均可单独回退。

---

## 8. 参考材料

- [全量源码诊断报告 §3.10](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [待修复清单 §3.4](../../待修复清单/待修复清单.md)
