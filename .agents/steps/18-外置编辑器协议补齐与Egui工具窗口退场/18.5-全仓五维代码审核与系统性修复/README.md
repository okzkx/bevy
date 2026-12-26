---
schema: agy-steps/v1
kind: segment
id: "18.5"
step: 18
title: 全仓五维代码审核与系统性修复
status: completed
status_label: 收官
summary: 基于 12 批 Gemini Carbon (High) 全仓 100% 只读代码审核（覆盖全部 11 个自研 crate 与全量 100 个 WGSL 着色器，并按升级后的六维标准补齐规范中文注释把关），在不破坏 116 项 BRP 接口的前提下，分 10 步系统性修复全量已核实 P0～P3 缺陷、同步/RAII/数值/分层问题并同步更新外部编辑器 agy-scenes，经 4 路 Carbon 六维收口复审修复与实机/Release 终验全绿收官
updated_at: "2026-12-26"
plan_doc: 施工计划：全仓五维代码审核与系统性修复十步拆解.md
---

# 18.5 全仓五维代码审核与系统性修复

> 状态：**✅ 收官**（2026-12-26 已合入 `step/18`）｜ 所属步骤：[步骤 18：外置编辑器协议补齐与 Egui 工具窗口退场](../README.md)

## 计划

赶在步骤 19（自然环境与氛围）正式铺开之前，借步骤 18 刚刚完成外置编辑器协议补齐与 Egui 工具窗口退场的窗口期，对 `ash_renderer` 全仓 11 个自研包与 100 个 WGSL 着色器做一次彻底的“全身体检 + 系统性根治”（执行期间按最新六维审核标准追加第六维“规范中文注释：简洁、关键、当前态”，并获准同步微调外部编辑器仓 `agy-scenes` 以本项目协议为准）——把本次全量只读审核揪出的 **1 项 P0 缺陷、30+ 项 P1 缺陷、30+ 项 P2 缺陷以及一批 P3 精简/分层/注释卫生项**，按从底层工具到上层驱动的依赖顺序拆成 10 个独立可编译验收的小步（`18.5.1`～`18.5.10`）逐项修透，并再做一轮 4 路 Carbon 六维收口复审、全量单测/架构守卫/Clippy 与实机验图。

**明确不碰什么（红线）**：
- 不破坏既有 **116 项**自定义 BRP 方法名与既有脚本兼容性；经授权同步更新 `agy-scenes`（`4691509`），将 `editor_snapshot.sections.virtual_cursor.held` 统一为规范按键名字符串数组（外置编辑器同时兼容旧布尔数组）、补齐 `history_seq` / `inspect_min_speed` / `inspect_max_speed` / `gltf_stream` 与 `sky.mie` 标量口径；
- 不提前承接已登记在[待修复清单](../../待修复清单/待修复清单.md)并排期归步骤 19 / 外置拓展的 `F28`、`F31`、`F35`、`F36`、`M1`、`M2`；
- 不提前开发步骤 19～21 的任何新渲染特效，不改 Bevy 上游源码，不放松 9 包分层 DAG、非 Vulkan 包零 `ash` 依赖与核心单文件 ≤ 700 行红线。

## 结果

已全部完成 10 个施工小步（`18.5.1`～`18.5.10`）、外部编辑器 `agy-scenes` 协议同步（`4691509`）与 4 路独立只读 `Gemini Carbon (High)` 六维收口复审修复（`15dfd376a`），所有验收门禁全绿：

- **编译、测试与静态检查**：11 个自研 crate 全量 `cargo test` 通过（共 **472** 项单测/架构测试 + `ash_macros` 编译期失败测试，0 失败）、11 crate `cargo clippy --all-targets --no-deps -- -D warnings` **0 警告**、`cargo check -p ash_renderer --example official_reference --features official-reference` 通过、Release 正式版编译成功（`target/release/ash_renderer.exe`，**62.52 MiB**）。
- **跨端契约与架构守卫**：着色器跨端布局守卫补齐至 **51 项**（覆盖 71 条管线）并解耦下沉至 `ash_render_core` / `ash_render_base` / `ash_render_features`；`architecture_tests.rs` 补齐 TOML 子表/`package` 别名/`bevy` 禁默认特性、`driver/` 禁反向引用 `ash_remote::` 与 `driver/render_loop/` / `ash_overlay/src/` 全目录扫描。
- **4 路 Carbon 六维收口复审闭环（`15dfd376a`）**：修复 `ColorScopeDraw` 收尾屏障 `dst_stage`（补 `FRAGMENT_SHADER | COMPUTE_SHADER` 串联 `AfterPostLdr`）、`ShadowTargets::commit_submitted` 跨槽 `built_cascades_mask` 失效、`apply_shadow_compact` `drawIndirectCount` 硬件能力校验、`scgi_stats`/`scgi_low_probe` 未初始化早退与 `FramePool::wait_all_inflight`、`GiFeature::reload_pipelines_idle` 唤醒冻结与重置历史、`resident_mesh_slot`/`blas_asset_id` 下沉至 `ash_scene::LodGroups` 并对齐 `ring_census`/`collect_resident_instances`/`selection`/`camera_focus`、`LightParams::merge_onto` 点切聚光默认方向、`PriorityWorkerPool` 降级日志与全仓 Rust/WGSL 20+ 处第六维规范中文注释。
- **Debug 实机 Sponza 联跑与视觉核验**：116 项自定义 BRP 发现一致；Sponza 103/103 网格与 69/69 贴图稳态就绪；实测 `spawn_shape`/`world.despawn_entity` 驱动 `SceneTreeCache` `tree_gen` `1 → 2 → 3` 实时递增（根治 P0）；`ColorScope` 与 `AfterPostLdr`（`gi_set view=1`）联跑正常；旋转相机后静止 `shadow_stats` 双帧槽 4 级联 **0 失配**；`spawn_lod` + `floor_anchor=true` 下 `ring_census` **0 失配**且 `selection_get`/`entity_details` 返回 `blas_status = "ready"`；`present_tonemap` 运行期热重载成功；`PrintWindow` 截屏（`ash_renderer/.temp/18.5/sponza_18_5.png`，`1618×947`，非白 `100.0%`）肉眼核验 Sponza 中庭 PBR 光影、旗帜与右上角 HUD 正常无异常；全程日志 0 ERROR / 0 panic（注：本机未安装 Vulkan SDK 验证层，启动日志含 1 条未找到 `VK_LAYER_KHRONOS_validation` 提示，同步验证层实测待安装 SDK 环境补充）。

## 任务与记录

| 编号 | 打算做什么 | 结果 |
|---|---|---|
| `18.5.1` | 加固工具线程池与过程宏，补齐并解耦着色器跨端布局守卫与编译器并行/ABI/SPIR-V 边界 | ✅ 完成（`508e82fcd`）：加固 `PriorityWorkerPool` / `ash_macros` / `ash_shader_compiler` 并行与边界校验，跨端布局守卫按层解耦补齐至 50 项 |
| `18.5.2` | 修复渲染底座交换链空壳、深度只读存储/屏障、常驻采样器在飞覆写、环形对账与通道托管状态机 | ✅ 完成（`ac0a1abf1`）：修复共享采样器/交换链/只读深度与常驻表同步生命周期，引入 `OwnedSetGroup`、`MonitorHistory::sample_seq` 与托管状态机修复 |
| `18.5.3` | 修复基础层光追重开失步、透明容量越界、Hi-Z 未初始化回读、光源参数校验与管线收口 | ✅ 完成（`092028cd2`）：修复光追关闭复位、透明容量钳制、Hi-Z 守卫、光源校验与 G-Buffer/光照状态机 |
| `18.5.4` | 修复后处理缩窗视图缓存与未初始化布局、图集在飞销毁、SMAA 录制序、8Hz 颜色回读阻塞与闲置依赖 | ✅ 完成（`9234c43a1`）：修复后处理视图缓存失效与未初始化布局、8Hz 异步镜像读回、图集安全回收并移除 `ash_render_base` 未用 `egui` 依赖 |
| `18.5.5` | 修复 SCGI 统计乒乓、时域历史失效、统计错槽、规格溢出 panic、图像视图 RAII 与内部依赖环 | ✅ 完成（`b7fc3b5cb`）：修复 GI 统计单次消费与规格边界、落地 `ScgiImage` RAII、消除内部循环依赖并重命名 `feature_stages.rs` |
| `18.5.6` | 修复阴影对账倍率、RT 阴影镂空/透明兼容、状态提前落账、阴影遮罩 RAII 与 IBL/SSAO/SSR 切场复位 | ✅ 完成（`5fe6a7153`）：修复阴影提交后落账、RT 阴影与遮罩 RAII、反射/SSAO/IBL 切场与回读守卫并补第 51 项 `PushReflectionComposite` 守卫 |
| `18.5.7` | 修复全仓 WGSL 着色器非 2 幂 Hi-Z 错杀、FP16 `+Inf`/`NaN`、SSR/SSAO 上采样偏移、透明法线与公共片段分层 | ✅ 完成（`865843bfa`）：全仓 100 着色器数值与算法修复、公共片段单向分层去重（`color_space` 下沉 `common/core/`）与注释规范化 |
| `18.5.8` | 根治 `SceneTreeCache` Bevy 0.20 观测器零触发 P0 与心跳死锁，修复贴图负缓存中毒、相机 NaN 与流式 glTF 越界 | ✅ 完成（`588cb75a9`）：落地 Bevy 0.20 组件限定观察器 + `PostUpdate` 监控与脏边沿代数推进，修复缩略图负缓存、相机 NaN 与流式 glTF 环/边界校验 |
| `18.5.9` | 修复视口 HUD 徽标门控/投影刷新/最小化守卫，修复远程协议光追误报、阻塞读曝光、分页短路与参数校验 | ✅ 完成（`a3cc4913c`）：修复 HUD 徽标与 `EguiFrame` 守卫、116 BRP 协议零阻塞/边界校验/去重序列化，并同步更新 `agy-scenes`（`4691509`） |
| `18.5.10` | 修复顶层驱动分帧 LOD 漏传、锚档回退、初始化半建逆序、热重载依赖图提交、计时边界与静态架构守卫盲区 | ✅ 完成（`363889d9a`）：补齐 `lod_variant_pending`、锚档回退、逆序初始化排空、`BcnCache` CWD 无关路径、`LocalLightLookupHook` 与 4 项架构守卫盲区 |
| 收口复审 | 4 路只读 `Gemini Carbon (High)` 六维复审并自动落实全部 P1～P3 修复 | ✅ 完成（`15dfd376a`）：修复 `ColorScopeDraw` 屏障、阴影跨槽掩码、`apply_shadow_compact` 校验、`scgi` 守卫/热重载、跨包锚档与 BLAS 统一及全仓注释同步 |

## 详细材料

- **本段施工计划**：[施工计划：全仓五维代码审核与系统性修复十步拆解](施工计划：全仓五维代码审核与系统性修复十步拆解.md)
- **所属步骤总纲**：[步骤 18 README](../README.md) ｜ [四段拆解施工计划](../施工计划：外置编辑器BRP协议补齐与Egui工具窗口迁出四段拆解.md)
- **项目规范与台账**：[学习目标实现步骤](../../学习目标实现步骤.md) ｜ [待修复清单](../../待修复清单/待修复清单.md) ｜ [AI 代码生成规范](../../../rules/代码生成规范.md) ｜ [System 错误处理规范](../../../rules/System错误处理规范.md)
