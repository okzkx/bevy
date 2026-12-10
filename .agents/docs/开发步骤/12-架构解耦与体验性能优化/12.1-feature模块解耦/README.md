# 12.1 feature 模块解耦（任务面板）

> 2026-12-10 立案（用户增补，⬜ 已立案，未开工；原编号 11.12，同日迁入步骤 12）。施工依据：[施工计划：feature模块解耦](施工计划：feature模块解耦.md)（2026-12-10 立案）。
> 本目录记录"实际做了什么"；计划文档只流转状态，不回写实现细节。

**一句话**：把 `remote/features` 的 17 个 BRP 功能适配模块（注册 91 个方法）从"直接 import 渲染内部的布局常量、GPU 资源句柄、`Context`/`readback_*`，自己解码"收成"每个功能自持一个窄控制面（设置应用 + 只读快照 + 取证），适配层只做协议翻译"；对外 91 个方法名、参数键、JSON 字段与取值逐字不变，渲染结果不变。本段沿用 11.5.4 已跑通的"BRP 改走转发 + `render/mod.rs` 重出口裁剪"模式，把范围从 Light 一个功能推广到全部 feature 适配层。

**状态：⬜ 已立案（2026-12-10，未开工）**——D1～D5 待拍板；开工前先按 11.4 是否落地重核引用点（本段按现役路径立案）。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 12.1.1 | 17 个适配模块逐文件盘 import/读回/解码与 91 个方法 JSON 基线，按三层归类，定 port 命名与白名单 | 待施工 |
| 12.1.2 | ssao 试点：功能侧出快照/stats/设置校验，适配层只翻译；`readback_image_region`/`SsaoTargets`/`Context` import 归零 | 待施工 |
| 12.1.3 | gi 试点：counter 解码/ring 状态/预算 clamp 收进功能侧，28 个常量 import 归零；JSON 不变 | 待施工 |
| 12.1.4 | 批量迁移：批次 A 布局常量（ibl→color_scope→ray_tracing→cluster→gap）、批次 B 读回（ssr→ibl/ray_tracing→render_settings→cluster）、批次 C 纯设置核对 | 待施工 |
| 12.1.5 | 收口：`render/mod.rs` 重导出收窄（D5）、依赖面表归档、批次提交 | 待施工 |

## 前置闸门

- **先做 12.1.1（只读）**：D1 对象口径未确认前不落代码；若 D1 改指 `render/frame/render_features.rs` 或三面合并，按新对象重写计划。
- **开工前记录基线**：`cargo test -p ash_renderer --lib` 通过数、`cargo clippy -p ash_renderer` 告警数、91 个方法 JSON 口径（无运行实例时按代码口径 + 历史记录，并明示"未运行"）。
- **11.4 若先落地**：`resident/tables`、`registry` 与常量搬家后，按新目录重核 §2.2 的引用点；本文路径视为立案时路径。

## 判定线（草案）

1. 91 个 BRP 方法名、参数键、JSON 字段与取值逐字不变（基线逐条对照；无实例注明代码口径）。
2. `remote/features` 对布局常量、GPU 资源类型、`Context`、`readback_*` 的直接 import 归零；白名单（如 `PerfLedger`）逐条登记。
3. 渲染零回退：lib 测试通过数不减、clippy 零新增、`cargo check` 全过。
4. 功能模块不 import `remote`（现役已满足，保持）。
5. 参数语义保持：未知键/越界拒绝、缺省不动、错误串与 `params.rs` 一致。
6. `render/mod.rs` 被 remote 使用的重导出逐条核销，保留/删除清单归档。
7. 运行期读数无实例可测时按 11.6 做法披露，不把"未测"写成"已过"。

## 边界

- 不改 BRP 契约（方法名/参数键/JSON 字段与取值）；不改渲染行为/WGSL/绑定/UBO 布局/帧编排。
- 不改文件位置（port 放功能现有文件或功能目录内新增）；不搬 `passes`/`resident`（11.4 对象）。
- 不加依赖、不引入反射/宏生成 port、不做自动注册框架；不做 overlay 视觉重写。
- 只做"协议层 → 功能控制面"单向依赖；功能模块不得反向 import `remote`/`overlay`。

## 材料

- [施工计划：feature 模块解耦](施工计划：feature模块解耦.md)（2026-12-10 立案；含 17 模块实测、三层耦合表、port 三件套、分阶段与 D1～D5）。
- [11.5.4 GI 与 BRP 改走转发](../../11-代码学习和结构优化/11.5-Light代码优化/11.5.4-GI与BRP改走转发.md)（先例）。
- 代码入口：[remote/mod.rs](../../../../../ash_renderer/src/remote/mod.rs)、[render/mod.rs](../../../../../ash_renderer/src/render/mod.rs)、[remote/features/](../../../../../ash_renderer/src/remote/features/)。
