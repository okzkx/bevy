# 施工计划：feature 模块解耦

> 2026-12-10 立案（用户增补；原编号 11.12，同日迁入步骤 12 改编 12.1）。**本段只做文档立案，未改任何代码**；D1～D5 待拍板，未拍板前不开工。
> 用户原话：`/doc-plan-register 11.12 feature 模块解耦`（无补充说明；同日经用户指令迁入步骤 12 为 12.1）。

## 1. 立项目标

把 `ash_renderer/src/remote/features/` 下的 17 个 BRP 功能适配模块（共注册 91 个方法）从"直接 import 渲染内部布局常量 / GPU 资源句柄、自己解码"收成"每个功能自持一个窄控制面（设置应用 + 只读快照 + 取证），适配层只做协议翻译"。

一句话边界：**对外 91 个 BRP 方法名、参数键、JSON 字段与取值逐字不变；渲染结果不变；适配层不再知道渲染内部的 ABI。**

de 耦合的定义（本段采用的判定口径）：

- 解耦不是"把 `remote/features` 搬走"或"删掉 BRP"，而是把**功能实现与协议壳之间唯一的接触面**从"内部类型/常量/资源全量可见"收窄为"功能模块主动暴露的少数函数与纯数据类型"。
- 解耦后，布局常量、counter 解码、读回采样、clamp 校验、帧内借用的先后顺序都归功能模块；`remote` 只负责 serde 校验、拼 JSON、把错误落成字符串返回。
- 这是 11.5.4 已经做过一次的同一件事：`LightStore` 收成 `LightClusterTable` 私有字段后，BRP 四个方法改走 `spawn_light`/`light_record`/`update_light`/`remove_light` 一类转发方法，`render/mod.rs` 删掉 `LightStore` 重出口，而方法名/参数键/JSON 字段逐字不变。12.1 把同一模式从 Light 一个功能推广到 `remote/features` 全部 17 个模块。

## 2. 现役结构实测（2026-12-10）

### 2.1 规模与注册方式

- 适配层：`ash_renderer/src/remote/features/`，17 个模块文件（`mod.rs` 只做模块声明，20 行）。
- 注册：`ash_renderer/src/remote/mod.rs`（267 行）用链式 `with_method_main` 注册 **91 个** BRP 方法，方法名统一 `ash_renderer/<feature>_<verb>`；协议面注册是单点，这是本段可以"只改实现侧、不动协议"的结构基础。
- 文件规模：`gi.rs` 1457 行、`ssao.rs` 420 行、`cluster.rs` 345 行、`cull.rs` 334 行、`grading.rs` 328 行、`ssr.rs` 326 行、`ray_tracing.rs` 315 行、`sky.rs` 314 行、`render_settings.rs` 242 行、`color_scope.rs` 191 行、`lod.rs` 190 行、`shadow.rs` 171 行、`residency.rs` 167 行、`gap.rs` 91 行、`draw_stats.rs` 80 行。
- `remote/common/` 只有 `params.rs`/`readback.rs`/`cpu_reference.rs` 三件；`params.rs` 提供 `parse_params`/`invalid_params`/`res`/`res_mut` 等小工具，注释写明"只被 remote 内各方法族消费"。
- 适配模块之间没有互相 import（实测 `remote::features::` 交叉引用为零），隔离面本身是好的；问题只在于它们与 `render` 内部的接触面过宽。

### 2.2 与渲染内部的耦合，按穿透深度分三层

| 层 | 模块 | 实测证据 | 解耦后它需要什么 |
|---|---|---|---|
| ① 纯设置翻译 | `sky`（只 import `SkySettings`）、`grading`（`GRADING_PRESETS`/`AutoWbState`/设置与关键帧类型）、`gap`（`MAX_LOD_LEVELS` + `scene` 类型）、`shadow`/`lod`/`residency`/`cull`/`draw_stats`（只 import `scene`/`CullDiagnostics`/`IndirectStats`） | 设置类型已是纯数据，写入走资源 | 基本无需 port，核对参数校验与 JSON 即可 |
| ② 布局常量与解码 | `gi`（约 50 个 `render` 符号，含 16 个 `COUNTER_*`、12 个 `GI_*`/`PATCH_*`/`RING_*` 常量）、`ibl`（`IBL_*` 6 个 + 采样器键函数）、`color_scope`（`COLOR_SCOPE_*` 5 个）、`ray_tracing`（`BLAS_ADDRESS_SIZE`/`TLAS_INSTANCE_SIZE`）、`cluster`（`TRANSPARENT_CAPACITY`、`LIGHT_*`） | 适配层自己拼 buffer 偏移、自己解 counter 位域，布局一改两处同时炸 | 功能侧出快照/常量访问函数，适配层拿具名字段 |
| ③ GPU 资源读回 | `ssao`/`ssr`（`readback_image_region` + `Context` + `PerfLedger` + `*Targets`）、`ibl`（`readback_buffer` + `IblEnvironment`）、`ray_tracing`（`readback_buffer`/`readback_debug_image` + `RayScene`/`RayTracingTargets`）、`cluster`（`MeshPool`/`TransparentTargets`/`Context`）、`render_settings`（`ExposureTargets`/`FramePool`） | 适配层直接碰 GPU 目标与帧上下文，读回策略（如 ssao 的 1/16 抽样、5.8 MB 全图解释）写在协议层 | 功能侧出"只读快照"与"取证"函数，内含读回与采样策略 |

结论：真正深耦合集中在 `gi` + 6 个读回模块；9 个模块已经只写设置。迁移不必一刀切，先按层做试点。

### 2.3 公共面

`ash_renderer/src/render/mod.rs`（243 行）把 `passes/`、`resources/`、`core/` 的内部符号平铺重导出，注释写明"上层（driver 的帧编排、overlay、remote）只消费本层重出口的类型，不进子模块内部"。当前的重出口面等于"所有内部符号对 remote 可见"，这是适配层能 import 到 `GiSetLayout`/`SsaoTargets`/`readback_image_region` 的直接原因。11.5.4 已示范一次收窄：删掉 `LightStore` 重导出后 `git grep LightStore` 在 `driver/`、`remote/`、`render/mod.rs` 零命中。

### 2.4 先例：11.5.4 已跑通的同一模式

- 只改内部方法名与资源类型；BRP 方法名、参数键、返回 JSON 字段逐字不变。
- 只在 `render/mod.rs` 删"外部确实不再需要"的重导出；`git grep` 证明零残留。
- 判定线是"JSON 逐字一致 + 编译/测试全过 + 重出口裁剪有清单"，不是重构后的新 API。
- 该段运行时读数同样无实例可测，按"代码口径 + 历史记录"核销，12.1 沿用同一披露方式（见判定线⑦）。

### 2.5 与相邻段的关系

- `11.4`（resident 与 layout 结构优化）**立案时未开工**（后于 2026-12-10 收官）。它把 `resident/tables`、`layout_registry` 等搬家；本段立案按**当时路径**写，12.1.1 施工前必须按新目录重核引用点，本文表格中的路径随之作废为"立案时路径"。
- `11.5`、`11.6` 已收官，11.5.4 是直接先例；`11.7`、`11.8`、`11.9` 与本段无文件冲突；`11.10`、`11.11` 为纯 UI / 日志段，可并行立案。
- 步骤 11 既有结构优化段都遵守"不改 BRP 契约"，本段同样把"方法名/参数/JSON 不变"列为第一判定线。

## 3. 目标形态

### 3.1 分层

```
remote/features/<feature>.rs     协议壳：serde 校验 + 调 port + 拼 JSON + 错误串
        │  只依赖 ↓ 的 port（不 import render 内部类型/常量/资源）
render/passes/<feature>/*.rs     功能控制面：apply_settings / snapshot / stats（读回/解码/采样）
        │
render/passes/<feature> 内部     GPU 目标、布局常量、counter 环、读回实现
```

### 3.2 控制面三件套（D2 待拍板）

以 ssao 为例，目标形态（命名待 D2 定）：

- `apply_ssao_settings(&mut SsaoSettings, params) -> Result<(), &'static str>`：参数合法性、取值范围、依赖关系（如"质量档 → 采样数"）全部收在功能侧；协议层不再逐字段 clamp。
- `ssao_snapshot(&World) -> SsaoSnapshot`：纯数据（enabled/quality/当前帧状态等），无 GPU 句柄、无 `Context`。
- `ssao_stats(&World) -> SsaoStats`：读回与采样策略（1/16 抽样、均值/占比）随功能走；协议层只把 `SsaoStats` 映射成既有 JSON 字段。

`gi` 的形态同理：`gi_snapshot`/`gi_stats` 提供 counter 解码（16 个）、ring 状态、`shadow`/`rt`/`gi` 各段读数与预算 clamp，协议层只做字段映射。`gi_set` 的"规格四件只允许在关态改"这类规则也归功能侧校验。

### 3.3 协议层剩余职责

- 解析 `params`（`params.rs` 的未知键拒绝语义保持）；
- 调 port、把错误映射为既有错误串；
- 拼 JSON：**字段名、字段顺序、取值、缺省行为全部保持**；
- 不 import：布局常量（`*_SIZE`/`*_WORDS`/`*_CAPACITY`/`*_COUNT`/`*_SET_DESC` 等）、GPU 资源类型（`*Targets`/`Context`/`readback_*`/`RingUpload` 等）、`wgpu`/`ash`。

## 4. 分阶段与任务

### 12.1.1 盘点与契约基线（只读，不改代码）

- 17 个模块逐文件列：方法清单、参数、当前 import 的 render 符号、读回/解码逻辑、写入的设置类型；按 §2.2 三层归类。
- 记录 91 个方法的 JSON 基线：能起实例时跑 `brp`；无实例时以代码口径（字段名/缺省/错误串逐条抄录）+ 历史记录（如 11.8 的 `gi_stats` 读数）为基线，并注明"未运行"。
- 定 port 命名与放置规则（`<feature>_port.rs` 放功能目录，还是直接挂在既有模块文件），以及白名单（是否允许 `PerfLedger` 只读留在协议层）。
- 产出：`12.1.1-适配层清单与基线.md`。

### 12.1.2 试点 ssao

- `passes/ssao` 增控制面（快照 + stats + 设置校验），`remote/features/ssao.rs` 改为只调 port；删掉 `readback_image_region`/`SsaoTargets`/`Context` import。
- 核销：ssao 方法 JSON 逐字一致；适配层对上述符号的 import 归零；`cargo test -p ash_renderer --lib` 全过。
- 选 ssao 的理由：文件小（420 行）、读写面清晰、读回策略有解释价值，适合当"最小可验证切片"。

### 12.1.3 试点 gi

- `passes/gi` 增快照/解码/预算校验；`remote/features/gi.rs` 只翻译；28 个常量 import 归零；`gi_stats`/`gi_motion`/`gi_set`/`gi_census` JSON 不变。
- 注意借用顺序：`cluster_census` 曾在 11.5.4 因 mutable/immutable 借用冲突把"一次只读借用"提前；gi 的 port 函数应保持"只读一次、写放在后"的形状。
- 核销：同 12.1.2，外加 `gi` 是最大文件（1457 行）且含 16 个 counter 解码，作为"深耦合可拆"的主要证据。

### 12.1.4 批量迁移（按 §2.2 分层顺序）

- 批次 A（布局常量层）：`ibl` → `color_scope` → `ray_tracing` → `cluster` → `gap`。
- 批次 B（读回层）：`ssr` → `ibl`/`ray_tracing` 的读回部分 → `render_settings` → `cluster`。
- 批次 C（纯设置核对）：`sky`/`grading`/`shadow`/`lod`/`residency`/`cull`/`draw_stats`，只核对参数校验与 JSON，不新增 port。
- 每批核销：该批适配层 import 目标归零、该批方法 JSON 不变、`cargo check`/`cargo test` 通过；每批单独提交（用户授权提交时）。

### 12.1.5 收口

- `render/mod.rs` 的重导出按 D5 收窄：被 remote 用到、且已由 port 替代的内部符号逐条删除；删除后用 `git grep` 在 `driver/`、`overlay/`、`remote/` 验证零残留，留下"保留清单 + 删除清单"。
- 归档：`remote/features` 对 render 的依赖面表（迁移后应为"只有 port 函数与纯数据类型"）。
- 若 D4 拍板同段迁移：overlay 页面当前直接读 `*Settings`/`diagnostics` 的地方改走同一 port；否则本段冻结在协议层，overlay 迁移另立新段（见 D4；原拟 11.13 已改挂移动和操作优化，现已迁为 12.2）。

## 5. 判定线（草案，待拍板后转正）

1. **契约逐字不变**：91 个 BRP 方法名、参数键、JSON 字段名与取值不变；以 12.1.1 基线逐条对照。无运行实例时以代码口径核销并写明"未运行"。
2. **接触面收敛**：`remote/features` 不再直接 import 布局常量、GPU 资源类型、`Context`、`readback_*`；白名单（如 `PerfLedger`）逐条登记在 12.1.1 并只在 D2 允许时保留。
3. **渲染零回退**：`cargo test -p ash_renderer --lib` 通过数不减；`cargo clippy -p ash_renderer` 不新增 warning；`cargo check` 全过。
4. **方向不反转**：功能模块（`render/passes`、`render/core`、`render/resources`）不 import `remote`（现役已满足，保持并 `git grep` 核验）。
5. **参数语义保持**：未知键拒绝、越界拒绝、缺省不动、关态限制等 `params.rs` 语义与功能侧校验一致；错误串保持既有文本。
6. **重出口有账**：`render/mod.rs` 被 remote 使用的重导出逐条核销，未用即删；保留/删除两份清单归档。
7. **披露口径**：运行期读数（`ssao_stats`、`gi_stats` 等）无实例可测时，按 11.6 做法以代码口径 + 历史记录核销并明示未测，不把"未测"写成"已过"。

## 6. 待拍板

- **D1 对象口径**：确认 12.1（原 11.12）= `remote/features` 17 个 BRP 功能适配模块与功能实现解耦（本计划假设）。若用户实际指 `render/frame/render_features.rs` 帧输入束的"三面合并 / 每功能注册"，或指 `render` 三个消费面（driver/overlay/remote）的公共面收窄，则按新对象重写本计划。
- **D2 port 形状**：三件套（设置应用 / 只读快照 / 取证）的命名、放置（新增 `<feature>_port.rs` 还是并入既有文件）、以及白名单（`Context` 是否允许出现在 `perf_stats`；`PerfLedger` 只读是否算"内部"）。
- **D3 试点顺序**：先 ssao + gi 两个试点（推荐），还是按 §2.2 层全量一次性铺开。
- **D4 overlay 页面**：当前 overlay 页面直接读 `*Settings` 与 `diagnostics`；是否在本段一并改走 port（牵动 UI 代码），还是本段只冻结协议层、页面迁移另立新段（默认后者；原拟 11.13 已改挂移动和操作优化，现已迁为 12.2）。
- **D5 重导出收窄幅度**：`render/mod.rs` 只删"remote 已改用 port 后确实没人用"的符号（保守，推荐），还是连带把对 `driver`/`overlay` 的公共重出口一起收窄（接近 11.5.4 的力度）。

## 7. 边界

- 不改 BRP 契约：方法名、参数键、JSON 字段与取值是"对外最外层壳"，本段只换壳后面的实现路径。
- 不改渲染行为、WGSL、着色器绑定、UBO/记录布局、帧编排顺序；不改 `LightRecord` 等既有记录布局。
- 不改文件位置与目录结构：port 放在功能现有文件或功能目录内新增文件；不搬 `passes`/`resident`（那是 11.4 的对象）。
- 不新增 crate 依赖；不引入反射/宏生成 port；不做"自动注册"框架。
- 不接管 `layout_registry` 与常量收敛（11.4 对象）；不改 `*_SET_DESC` 的登记方式。
- 不做 overlay 视觉重写；不删 `remote/common` 的现有工具（除非 port 迁移后确无用，且列入 D5 清单）。
- 只做"协议层 → 功能控制面"的单向依赖；功能模块不得反向 import `remote`/`overlay`。

## 8. 依赖与顺序

- 11.4 立案时未开工（后于 2026-12-10 收官）；本段按当时路径立案。12.1.1 开工前按 11.4 新目录重核 §2.2 的引用点，本文路径视为"立案时路径"。
- 11.5.4 先例可直接引用；11.6 的文件命名已定型，port 文件名按 11.6 规则取全称（如 `ssao_stats.rs`、`gi_port.rs`）。
- 11.7/11.8/11.9 与本段无冲突；11.10/11.11 是纯 UI/日志段，可与本段并行立案，不共享文件。
- 建议顺序：12.1.1 → 12.1.2 → 12.1.3 → 按批次 12.1.4 → 12.1.5；每批独立核销、独立提交（获授权时）。

## 9. 风险与回退

- **无运行实例**：91 个方法的 JSON 只能以代码口径 + 历史记录为基线，判定线①的强度弱于有实例时；12.1.1 必须把基线做成可复核的文本（字段逐条），并明示"未运行"。
- **port 抽取改变借用顺序**：只读快照与设置写入的先后可能触发 borrow checker（11.5.4 `cluster_census` 先例）；对策是 port 函数只收 `&World`/`&mut World` 的窄接口，内部一次性取只读、写放最后。
- **`Context` 回引**：`perf_stats` 一类方法若把 `Context` 当参数传给 port，等于把宿主接口塞回功能层；D2 需明确"port 不持有帧上下文，只收 `&World`"。
- **重导出收窄误删**：`render/mod.rs` 的符号可能被 `driver`/`overlay` 使用；D5 的删除清单必须逐条 `git grep`，不能只按 remote 判断。
- **回退**：逐批回滚即可；不动数据布局、不动协议，回滚无迁移成本。

## 10. 材料

- [11.5.4 GI 与 BRP 改走转发](../../11-代码学习和结构优化/11.5-Light代码优化/11.5.4-GI与BRP改走转发.md)（同一模式的先例与判定口径）。
- [11.4 施工计划：resident 与 layout 结构优化](../../11-代码学习和结构优化/11.4-resident与layout结构优化/施工计划：resident与layout结构优化.md)（目录/常量归位，2026-12-10 已收官）。
- [11.8 施工计划：SCGI 静态/收敛跳过](../../11-代码学习和结构优化/11.8-SCGI静态收敛跳过/施工计划：SCGI静态收敛跳过.md)（`gi_stats` 读数的历史口径）。
- 代码入口：[remote/mod.rs](../../../../../ash_renderer/src/remote/mod.rs)、[render/mod.rs](../../../../../ash_renderer/src/render/mod.rs)、[remote/features/](../../../../../ash_renderer/src/remote/features/)、[remote/common/params.rs](../../../../../ash_renderer/src/remote/common/params.rs)。
