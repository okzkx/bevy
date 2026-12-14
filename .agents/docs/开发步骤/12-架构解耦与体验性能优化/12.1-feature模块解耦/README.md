# 12.1 feature 模块解耦（任务面板）

> 2026-12-10 初版立案（原编号 11.12，同日迁入步骤 12）；2026-12-14 按用户新诉求修订口径并收官。施工依据：[施工计划：feature模块解耦](施工计划：feature模块解耦.md)。
> 本目录记录“实际做了什么”；计划文档只流转状态，不回写实现细节。

**一句话说明**：本段把 `ash_renderer` 各渲染 feature 从“横向切碎在 `driver`/`render`/`overlay`/`remote` 九处中央胶水、协议层穿透底层 GPU ABI”收口为“每个 feature 自持运行时自治包（`<Feature>Gpu` + 统一设置注册 + 幂等 `resize`）、自报帧追踪（`Prepared<D>` 消除 `draw_frame.rs` 310 行猜原因链）、暴露唯一控制面（设置校验/快照/取证）与统一阅读名片”，为后续 12.3 SCGI 优化与 12.4 全仓收口提供低耦合、单跳可读的功能边界；本段零行为变化、不改 91 个 BRP 方法名/参数键/JSON 契约、不改 WGSL/绑定/UBO 布局与九段静态 Vulkan 录制序、不引入动态 `Box<dyn RenderFeature>` 黑盒或通用 RenderGraph。

**状态：✅ 收官（2026-12-14，分支 `goal/12.1`，待用户评审并回；D1～D6 按推荐默认值落定）**——12.1.1～12.1.6 全部完成：10 个 `<Feature>Gpu` 自治包 + 10 个 `*_port.rs` 窄控制面落地；`init_chain!` 54 → 23、`draw_frame.rs` 1,049 → 737 行（49 处硬编码 `mark_reason` 清零）、`remote/features` 16 模块 5,155 → 1,750 行、`render/mod.rs` 删 189 个内部符号、13 个 `passes/*/mod.rs` 补齐阅读名片；`cargo test --lib` 223 passed / `clippy` 0 新增 warning / 0 反向依赖 / 0 跨 pass 循环；运行期 BRP 端到端未测已如实披露。

## 任务与施工记录

| 任务 | 内容 | 记录 |
|---|---|---|
| 12.1.1 | 全量盘点与基线冻结（只读）：13 个 `passes` 资源分组、16 个 `remote/features` 模块与 91 方法 JSON 基线、`driver` 77 处 `frame_trace` 归属、`overlay`/BRP 参数差异表、`render/mod.rs` 86 条重出口清单 | ✅ [12.1.1-基线与依赖面盘点](12.1.1-基线与依赖面盘点.md) |
| 12.1.2 | 骨架 + `ssao` 端到端试点：`Prepared<D>` + 统一 Settings 注册入口 + `SsaoGpu` + `ssao_settings.rs`/`ssao_port.rs`；验证四刀全链路、UI/BRP 范围闭合与 `draw_frame` 瘦身 | ✅ [12.1.2-骨架与ssao端到端试点](12.1.2-骨架与ssao端到端试点.md) |
| 12.1.3 | `gi` 深度试点：`GiGpu` + `gi_port.rs` 收走约 50 个 `render` 内部符号与读回解码，统一 `on_submitted` 与 `Prepared<GiFrameDraw>`，7 个 GI BRP 方法 JSON 逐字不变 | ✅ [12.1.3-gi深度试点](12.1.3-gi深度试点.md) |
| 12.1.4 | 批量迁移：批次 A（`ssr`/`ray_tracing`/`ibl`/`sky`/`shadow`）→ 批次 B（`post` 链/`cluster`/`transparent`）→ 批次 C（`visibility` 链/`gap`/`residency`/`draw_stats`），每批独立核销 | ✅ [12.1.4-批量迁移记录](12.1.4-批量迁移记录.md) |
| 12.1.5 | 编排与门面收口：`draw_frame.rs` 310 行猜原因链清零、`vulkan_lifecycle.rs`/`resize.rs` 复核、`render/mod.rs` 按门面裁剪（`git grep` 核销）、各 feature `mod.rs` 阅读名片补齐、消除两处跨 pass 双向边 | ✅ [12.1.5-编排与门面收口](12.1.5-编排与门面收口.md) |
| 12.1.6 | 验收核销与归档：`check`/`test`/`clippy` 全绿、依赖面收口对照表归档、判定线 1～8 逐条核销（无运行实例按口径明示） | ✅ [12.1.6-判定线核销](12.1.6-判定线核销.md) |

## 前置闸门

- **先拍板 D1～D6 再开工**：尤其是 D1（四刀全做 vs 拆段）、D2（`<Feature>Gpu` 合并粒度）与 D6（与 12.3 的先后顺序）。
- **先做 12.1.1（只读）**：冻结 `cargo test -p ash_renderer --lib` 通过数、`cargo clippy -p ash_renderer` 告警数、91 个 BRP 方法 JSON 基线与 `render/mod.rs` 86 条 `pub use` 基线。
- **12.1.2 试点闸门**：`ssao` 端到端试点完成后先复盘借用体验与阅读清晰度，确认模板好用再进 12.1.3/12.1.4。

## 判定线（草案）

1. 91 个 BRP 方法名、参数键、JSON 字段与取值逐字不变（对照 12.1.1 基线；无实例注明代码口径）。
2. `remote/features/` 对布局常量、GPU 资源、`Context`、`readback_*` 的直接 import 归零；白名单（如 `PerfLedger`）逐条登记。
3. `draw_frame.rs` 末尾 310 行/77 处硬编码 `frame_trace` 猜原因链下沉为各 feature 自报 `Prepared<D>`；`*Settings` 注册收敛至单一入口。
4. 迁移 feature 收成单资源 `<Feature>Gpu`（字段序保拆除序），`driver/resize.rs` 只调幂等 `resize`。
5. `remote/features` 与 `overlay/tool_window` 参数范围单一真源（消除如 SSAO `radius_m` 冲突）；参数校验与 `params.rs` 错误语义不变。
6. 分层方向不反转：`render/` 不反向 import `driver`/`overlay`/`remote`/`scene`；`render/passes/` 无新增循环依赖。
7. `render/mod.rs` 重出口按门面收窄并归档保留/删除清单；各迁移 feature 的 `mod.rs` 带统一阅读名片。
8. `cargo check`/`cargo test --lib`（含 SCGI 提交发布顺序单测）全过、`clippy` 零新增 warning、WGSL/UBO/绑定零改动；运行期未测项如实披露。

## 边界

- 零行为变化：不改渲染结果、WGSL、绑定/UBO 布局与九段静态 Vulkan 录制序；不改 BRP 契约。
- 不引入过度抽象：不造 `Box<dyn RenderFeature>` 动态插件、不造通用 RenderGraph、不引宏/反射、不加依赖。
- 不推翻 11.4/11.6 定案：不重排 `render` 五层目录、不拆 crate，新增文件用完整主角名词命名。
- 不接管 12.2（相机交互）、12.3（SCGI 执行速度优化）、12.4（全仓大文件/共享类型/逃生口/注释收口）。

## 材料

- [feature 模块架构与控制面导读](feature模块架构与控制面导读.md)（面向读代码者的全链路走读：自治包初始化/resize/帧追踪/BRP 控制面与 `git diff --stat` 解析）。
- [施工计划：feature 模块解耦](施工计划：feature模块解耦.md)（2026-12-14 修订并收官；含四刀方案、现役实测、改前后对照、6 阶段任务、判定线 8 条与 D1～D6）。
- [11.5.4 GI 与 BRP 改走转发](../../11-代码学习和结构优化/11.5-Light代码优化/11.5.4-GI与BRP改走转发.md)（控制面裁剪先例）。
- 代码入口：[render/mod.rs](../../../../../ash_renderer/src/render/mod.rs)、[driver/vulkan_lifecycle.rs](../../../../../ash_renderer/src/driver/vulkan_lifecycle.rs)、[driver/render_loop/draw_frame.rs](../../../../../ash_renderer/src/driver/render_loop/draw_frame.rs)、[remote/mod.rs](../../../../../ash_renderer/src/remote/mod.rs)、[remote/features/](../../../../../ash_renderer/src/remote/features/)。
