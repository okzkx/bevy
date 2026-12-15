# 步骤 13：全项目分模块重构

对应[执行路线图](../学习目标实现步骤.md)。本 README 是步骤索引与材料目录；各段任务面板与施工计划均已按模块立项入对应 `13.x-*` 段目录。

**目的**：步骤 12 中，SCGI（12.3）与阴影（12.4）两个最沉重、性能与观感最薄弱的渲染子系统已完成（或正收官）全栈重构，并确立了“`<Feature>Stage`/`<Feature>Gpu` 运行时自治 + `config/resources/passes/port` 四层目录 + 唯一参数真源 + `DEVICE_LOCAL` 显存归位 + `on_submitted` 提交后发布”的工程标杆；原计划作为单段收尾的 `12.5 全量整理重构优化` 已不足以承载全仓 351 个 `.rs` 与 84 个 `.wgsl` 的系统性分模块重构。因此将原 `12.5` 正式升格转为独立**步骤 13**，基于全量源码逐文件审计，在严格保留项目设计目标、顶层代码分层结构以及全部现有性能/画面渲染技术与 feature 不变的前提下，自底向上按模块、按功能拆解为 **`13.0`～`13.11` 十二段**分步重构完整项目。

**一句话说明**：本步在 GI（12.3）与阴影（12.4）完成全栈重构之后，将原 `12.5` 升格为独立的分模块全项目重构工程，按严格自底向上的依赖顺序把 `ash_renderer` 全部 351 个 `.rs` 与 84 个 `.wgsl`（涵盖 `common`/`render/core`/`render/registry`、`render/resident`/`ray_tracing`、主几何与可见性、光照与透明、天空与 IBL、SSAO 与 SSR、后处理与 UI GPU 底层、`scene` 机制与资产流送上传、帧编排录制与观测统计、egui 调试界面与 BRP 远程通道，以及 GI/阴影极少数静态卫生残余）拆分为 `13.0`～`13.11` 十二个可独立编译验证的施工段，统一架构范式、清零跨层泄漏与实抓同步/显存/逻辑缺陷，为后续大世界功能演进与新渲染特性铺就零历史债的工程底座；本步严格保留项目设计目标、顶层六层无环结构与全部现有渲染技术/画质/性能/93 项 BRP 契约不变，不新增 Rust crate 依赖、不修改 Bevy 上游 crate、不引入动态 `Box<dyn RenderFeature>` 或通用 RenderGraph，也不主张外置拓展功能新增（如 VSM、VT、TAA、F22 IME、角色漫游等）。

**当前状态：⬜ 已立案（2026-12-15，原 12.5 升格拆解，纯文档未开工）**——全仓 351 `.rs` + 84 `.wgsl` 审计底座、总纲与 `13.0`～`13.11` 全部十二段施工计划及任务面板已入档；待步骤 12（尤其 `12.4 阴影全量优化`）收官并回主干，且用户拍板总纲 `D1`～`D8` 后，按 `13.0 → 13.1 → … → 13.11` 顺序逐段开工。

## 施工顺序

| 段 | 文件夹 | 范围（模块与功能拆分一句话摘要） | 验收重点（判定线草案） | 状态 |
|---|---|---|---|---|
| 13.0 | [`13.0-基线冻结与契约加固`](13.0-基线冻结与契约加固/README.md) | 冻结 `12.4` 并回后的全仓基线（文件/类型/测试/93 BRP 契约/双场景 release 性能与截图），并将全仓 UBO 与 GPU 记录纳入 `build.rs::HOST_LAYOUT_GATE` 与 `registry/tests.rs` 静态互证 | 基线报告入档、全部 UBO/GPU 记录纳入编译期 span 互证、`ALL_PIPELINES` 唯一性与反例契约单测全绿、零行为变化 | ⬜ 已立案（2026-12-15） |
| 13.1 | [`13.1-公共底座与Vulkan核心设施重构`](13.1-公共底座与Vulkan核心设施重构/README.md) | 重构 `common/` 与 `render/core/`：修 `Context::new` pNext 规范违规与 `Uploader::new` 半建泄漏、`half_to_f32`/`octahedral` 下沉解环、修 `ImageBarrier::record_with_memory` 吞阶段掩码与 `Swapchain`/`OneShotReadback`/`DescriptorWriter` 缺陷、下沉小端读取/PPM/一次性图像初始化/36B 管线模板/栈绑定助手、拆超大文件并清零核心死代码 | `core` 零反向依赖 `passes`、零 `VUID-02830`/零半建泄漏、热路径描述符绑定零堆分配、核心死代码与 `#[allow]` 清零、验证层含同步验证零 VUID | ⬜ 已立案（2026-12-15） |
| 13.2 | [`13.2-常驻资源池与光线求交基础设施重构`](13.2-常驻资源池与光线求交基础设施重构/README.md) | 重构 `render/resident/` 并合并 `render/ray_tracing/` 入 `render/passes/ray_tracing/` 四层骨架：拆 `instance_table.rs` 并把 `mark`/`occ_mark`/`lod_level` 迁 `DeviceStorage`、修 `MeshPool` 空迁移与空闲合并/`LightLedger` 帧槽位图、拆 `RAY_SCENE` 与懒分配 `RAY_DEBUG` 释放 33–132 MiB VRAM、收口 `RayTracingGpu::prepare` 并修 3 处 AS 泄漏/`ray_debug` MASK 隐身与 PCIe 原子争用 | `mark`/`occ_mark`/`lod_level` 迁入 `DEVICE_LOCAL`、默认 `debug=false` 省 ≥33 MiB VRAM、AS 泄漏与布局 VUID 清零、9 个 GI 单测归位、双目录合并为四层骨架 | ⬜ 已立案（2026-12-15） |
| 13.3 | [`13.3-可见性链与GBuffer几何管线重构`](13.3-可见性链与GBuffer几何管线重构/README.md) | 重构 `passes/visibility/` 与 `passes/gbuffer/`：按四层骨架拆解 `hiz.rs`/`cull`/`occlusion`/`lod`/`indirect`/`visibility_port`，`VisibilityGpu::prepare` 收回 `driver/prepare/{culling,lod,indirect}` 420 行并修 `OcclusionVerdict` 反转与冗余回读、评估消除 Hi-Z level 0 75% 死显存、`gbuffer` 采样器升进程级并复用 36B 管线模板 | 剔除/遮挡/LOD/Indirect/Hi-Z 回归全绿、`OcclusionDiagnostics` 与 `FrameTrace` 零矛盾、`probe_occlusion_entries` 按 mip 缓存读回、G-buffer 失真 `32B` 注释清零 | ⬜ 已立案（2026-12-15） |
| 13.4 | [`13.4-聚类光照与透明前向管线重构`](13.4-聚类光照与透明前向管线重构/README.md) | 重构 `passes/lighting/` 与 `passes/transparent/`：拆 577 行 `cluster.rs` 并归位 `light_store.rs`、`counts` 迁 `DeviceStorage` 消每帧 PCIe 写、`cluster_port` 去 `serde_json` 并修槽 0 无排空竞争、`gbuffer_composite.wgsl` 解耦调试早退与 IBL 复用；透明层建 `transparent_port`、修 `collect→sort` 缺 WAW 屏障、`counts` 迁 `DeviceStorage`、实现无透明行真跳过门控（省 105 dispatch）并收口 `TransparentFrame::record_*` | `collect→sort` WAW 同步闭环、`counts` 退出 PCIe、无透明场景跳过全部 105 趟 sort 与空前向 pass、`cluster_census`/`transparent_sort_check` 全绿、零画面偏移 | ⬜ 已立案（2026-12-15） |
| 13.5 | [`13.5-程序化天空与IBL环境光照重构`](13.5-程序化天空与IBL环境光照重构/README.md) | 重构 `passes/sky/` 与 `passes/ibl/`：解剖 1,452 行单体 `ibl/environment.rs` 为标准四层骨架 + `IblStage`/`IblGpu`（靠字段 Drop 序编译期根除 `L1219 panic!` 与 `Option<ComputePipeline>`、闭合 `new()` 泄漏、改 `on_submitted` 提交状态、合并 6 次 cubemap 回读为 1 次、守 `initialized` 防首帧前 VUID）；`sky` 收口 `SKY_PARAM_RANGES` 唯一真源、原子写与修正因果颠倒的 `trace_outcome` | `ibl` 零 `panic!`/零 `Option` 管线/单文件 <450 行、首帧前 `ibl_census` 零 VUID、`sky`/`ibl` 参数原子校验与 `trace_outcome` 吻合、IBL 自检与视觉一致 | ⬜ 已立案（2026-12-15） |
| 13.6 | [`13.6-屏幕空间AO与反射管线重构`](13.6-屏幕空间AO与反射管线重构/README.md) | 重构 `passes/ssao/` 与 `passes/reflection/`：立即修复 `ReflectionTargets::ensure` 漏清 `history_color`/`history_depth` 的 P0 显存泄漏与越界写、`ReflectionGpu::prepare` 收回 `driver/prepare/reflection.rs` 179 行（清 2 处 `too_many_arguments`）、`SsrFrameDraw` 零堆分配并去冗余屏障、建 `SSR_PARAM_RANGES` 对齐 UI/BRP 5 项漂移、修 `ssr.wgsl` 200 次重复投影与天空提前返回；`ssao` 归组四层、复用 `ColorTarget` 与 `one_shot_image`、修两处 port `slot` 越界 panic、修 `ssao_upsample.wgsl` 双边视深错与 `ssao.wgsl` 双 `mat4` 等价提速 | resize/切 `scale` 零 VRAM 泄漏与越界写、无效 `slot` 返回 `InvalidParams` 不 panic、`gpu_ssao_ms` 与 `gpu_ssr_ms` 持平或下降、双边边缘锐度与视觉对照通过 | ⬜ 已立案（2026-12-15） |
| 13.7 | [`13.7-后处理全链与UI渲染底层重构`](13.7-后处理全链与UI渲染底层重构/README.md) | 重构 `passes/post/`（4,632 行）与 `passes/overlay/`：修 `bloom` WAR 缺 `COMPUTE_SHADER`、`color_scope` 缺 `SHADER_READ`、`exposure` `measures` 迁 `DeviceStorage`、消 2 处 `.expect()` 与 10 处死 `Resource`，按拍板处理 `exposure.wgsl` 亮暗速率反转 / AutoWB 中性旁路 / TOD 色温单位；按四层拆解 `post/` 并补齐全套 `port/` 与 `POST_PARAM_RANGES`、`PostGpu::prepare` 收回 253 行；建统一 `OverlayGpu` 收编 `AtlasGpu`/`UiVertexRing`/`OverlayPipeline` 剥离 `overlay/paint.rs` 全部 `ash::vk`；WGSL 抽 `common/color_space.wgsl` | `post/` 四层单文件 <450 行、`render/mod.rs` 后链出口减半、`OverlayGpu` 自治且 `overlay/paint.rs` 零 `ash::vk`、后处理全套 BRP 与视觉回归通过 | ⬜ 已立案（2026-12-15） |
| 13.8 | [`13.8-场景机制与资产流送上传链重构`](13.8-场景机制与资产流送上传链重构/README.md) | 重构 `scene/` 与 `driver/{assets,upload,drawlist}/`：修 `blas_addresses` P0 双槽写读竞态、`residency` 视锥淘汰反写/LOD 冷却绕过/静门控漏量、`prepare` 先 `image_spec` 后 `bcn_direct`、`row_scan` 双去重集、`asset_readiness` 失败双计取消、`camera_guard` 晚一帧且误杀子树、`material_hook` 缺容器打 `info!`、`asset_ops`/`object_ops`/`test_entities`/`transform_edit` panic 与部分写、`camera_control` 失焦锁死；`spawn_lod_ladder` 迁 `generation/` 打破 3 目录循环、拆 `residency/` 与 `interaction/`、`bcn_cache` 消 5 处 `expect` 与 `bcn` 消 `unreachable!`、消 O(N²)/O(K×N) 与收窄 `scene/mod.rs` | `scene/mechanism` 依赖严格无环、P0/P1 缺陷全配单测回归、零生产 `expect`/`unreachable!`/`resource_mut` panic、流送/LOD/增量/12.2 相机回归全绿 | ⬜ 已立案（2026-12-15） |
| 13.9 | [`13.9-帧编排录制主干与观测统计重构`](13.9-帧编排录制主干与观测统计重构/README.md) | 重构 `render/{frame,stats,mod.rs}` 与 `driver/` 核心编排：`draw_frame.rs`（720L→~240L）拆四阶段并修 `prepare_ray_tracing` 顺序解 GI 首帧/resize 丢帧；`record_frame.rs` 保留九段显式录制序、去全函数 `#[allow(unsafe_op_in_unsafe_fn)]`、合并 12 处进出场屏障、等待列表零堆分配；单次 `device_wait_idle` Resize 并纳管 `GiGpu`；`GpuTimer` 4 次查池合 1 次、修 `SegmentId::Composite` 双重记账与 F32 `rings_shadow_ms` 细分、拆 `perf_ledger`/`gpu_timer`/`prepared`；大裁剪 `render/mod.rs` 重出口门面 | 九段录制序不变、`Composite` 不再双重记账、单次 resize 仅 1 次 `device_wait_idle`、`render/mod.rs` 裁剪留账且 `driver` 薄壳化达标、零 VUID | ⬜ 已立案（2026-12-15） |
| 13.10 | [`13.10-调试界面与BRP远程通道重构`](13.10-调试界面与BRP远程通道重构/README.md) | 重构 `overlay/`（27 文件）与 `remote/`（35 文件）：`overlay` 修 TOD 滑杆量纲、修 `light_gizmo_changed()` 每帧强重跑死循环、修 `paint.rs` `user_frees`/`user_sets` 顺序泄漏并缓存 `UiStream`、修 `frame_stats` 样本数恒 3、剥离 `ColorPage` `Update` 同步 GPU 回读、门控 `entity_tree` 独占系统与 BCn 负缓存、拆 `tool_window/mod.rs`（788L）与 `entity_tree/`（742L）、16 页全面对齐 `*_PARAM_RANGES`；`remote` 修 3 处非原子写与 `perf_stats` 37× 克隆/78× 排序、`features/{grading,render_settings}` 接新控制面瘦身、`ring_census` 下沉并删除 `remote/common/readback.rs`、`frame_dump` 消 `expect`、`edit` 下沉滞留 `scene` 机制 | 93 个 BRP 方法名/参数/JSON 100% 兼容、16 工具页交互体验零退化、`Camera`/`DirectLight` 静止页恢复 0.5s 节拍、`remote/` 零穿透 GPU/偏移、`overlay/paint.rs` 零 `ash::vk` | ⬜ 已立案（2026-12-15） |
| 13.11 | [`13.11-全仓卫生收口与双场景全量核销`](13.11-全仓卫生收口与双场景全量核销/README.md) | 清扫 GI（12.3）与阴影（12.4）标杆模块极少数静态卫生残余（不动算法与四层架构），执行全仓逃生口/`#[allow]`/版本号注释/文件名/分层依赖五项终审，完成 Sponza + Emerald Square 双场景 release 性能/VRAM/93 BRP/截图/验证层全量核销并同步阅读路线与待修复清单 | 全仓生产 `unwrap`/`expect`/`panic!`/`unreachable!` 与非白名单 `#[allow]` 归零、`clippy -D warnings` 与全单测/回归脚本全绿、双场景性能与显存优于或持平 13.0 基线、零 VUID、文档与台账闭环 | ⬜ 已立案（2026-12-15） |

## 判定线与验收口径（步骤级总览）

1. **三项不变硬约束**：项目设计目标（Bevy 禁渲染宿主 + ash Vulkan 1.3 Bindless + GPU-driven + 大世界流送）、六层无环架构与九段显式录制序、全部既有渲染 feature/技术栈与 93 个 BRP 方法契约 100% 保留。
2. **统一架构标杆达成**：全部渲染功能域按 12.3/12.4 标杆落地 `<Feature>Stage`/`<Feature>Gpu` 自治与 `config/resources/passes/port` 分层（轻量模块依 §2.1 不造空目录），`driver/render_loop/prepare/` 全面薄壳化，`remote/` 与 `overlay/` 全面收口至唯一控制面与 `*_PARAM_RANGES` 参数真源。
3. **缺陷与性能显性收益**：全量审计实抓的 P0/P1 同步隐患、VRAM 泄漏、PCIe 错放缓冲、逻辑反写、生产 `panic!`/`expect` 与 UI 死循环全部闭环并附回归单测；双场景 release 帧耗时与显存占用较 13.0 基线不退化（重点模块如透明 0 行跳过、RT 调试图懒分配、Hi-Z、SSAO/SSR 等价优化预期显著改善）。
4. **静态卫生全仓达标**：`cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿；`render/core` 零反向依赖、`render/` 零依赖上层、`scene/mechanism` 严格无环、`overlay/framework` 零 `ash::vk`、`remote/` 零穿透底层 GPU 句柄与裸偏移；注释版本号回潮与失真注释清零。
5. **通用验收口径**：沿用[路线图 §统一验收与性能口径](../学习目标实现步骤.md)，每段均在各自独立分支独立编译、测试与验收，禁止把未运行项写成已测通过。

## 边界（步骤级）

- **不改变渲染技术路线与功能范围**：不做离线烘焙/APV（外置条目 18）、不做 SSGI（条目 19）、不做 SSR 算法重写或平面反射（条目 20）、不做 TAA（条目 21）与 Motion Vectors（条目 22）、不做 VSM（条目 7）或虚拟纹理 VT（条目 6）、不做局部光阴影图集、不做 F22 IME/剪贴板功能新增、不做骨骼蒙皮与角色漫游（条目 12–16）。
- **不推翻已收官的 GI（12.3）与阴影（12.4）重构成果**：`13.11` 仅对两者执行极少数静态卫生项清理（如 1 处 `unreachable!`、几处 `#[allow]`、失真注释与 8 处冗余 `#[derive(Resource)]`），绝不改其算法、着色器数学与四层架构；跨模块公共件变动（如 `BufferRole::ShadowCounts`、`half_to_f32`、`octahedral`、`FrameUniforms` 解码）按接缝清单协同适配。
- **不改运行期日志级别与文案契约**（已由 11.11 收官；仅允许订正已证实事实错误的日志如 `32B→36B`、`三态→13态`）。
- **不引入新的 Rust crate 依赖，不修改 Bevy 上游 crate（`crates/*`）**。
- **不引入 `Box<dyn RenderFeature>` 动态分发黑盒或动态 RenderGraph**。
- **行为修正与纯重构严格分层**：凡涉及改变默认视觉或动态曲线的真 Bug 修复（如 `exposure.wgsl` 亮暗速率反转、`ssao_upsample.wgsl` 深度权重公式、`tod_grade` 色温单位、`color_grading` 中性旁路 AutoWB），均在总纲 D2～D5 与对应段单列待拍板项与独立 A/B 验收，绝不混入“零像素差”重构提交。

## 材料

- **总纲与审计底座（步骤根）**：
  - [施工计划：全项目分模块重构总纲](施工计划：全项目分模块重构总纲.md)（2026-12-15 ⬜ 已立案；含 12.5→13 升格说明、标杆范式、依赖拓扑、全仓 351 `.rs` + 84 `.wgsl` 归属矩阵、D1～D8 拍板清单与总判定线）。
  - [全量源码诊断报告：ash_renderer 全仓 351 文件分模块审计](全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)（2026-12-15 完稿；11 路全量逐文件通读实证，涵盖全部 P0/P1/P2/P3 问题、`file:line` 锚点、显存/同步/契约矩阵与 GI/Shadow 跨模块接缝）。
- **十二段独立施工计划与任务面板**：
  - [`13.0-基线冻结与契约加固`](13.0-基线冻结与契约加固/README.md) ｜ [施工计划](13.0-基线冻结与契约加固/施工计划：基线冻结与契约加固.md)
  - [`13.1-公共底座与Vulkan核心设施重构`](13.1-公共底座与Vulkan核心设施重构/README.md) ｜ [施工计划](13.1-公共底座与Vulkan核心设施重构/施工计划：公共底座与Vulkan核心设施重构.md)
  - [`13.2-常驻资源池与光线求交基础设施重构`](13.2-常驻资源池与光线求交基础设施重构/README.md) ｜ [施工计划](13.2-常驻资源池与光线求交基础设施重构/施工计划：常驻资源池与光线求交基础设施重构.md)
  - [`13.3-可见性链与GBuffer几何管线重构`](13.3-可见性链与GBuffer几何管线重构/README.md) ｜ [施工计划](13.3-可见性链与GBuffer几何管线重构/施工计划：可见性链与GBuffer几何管线重构.md)
  - [`13.4-聚类光照与透明前向管线重构`](13.4-聚类光照与透明前向管线重构/README.md) ｜ [施工计划](13.4-聚类光照与透明前向管线重构/施工计划：聚类光照与透明前向管线重构.md)
  - [`13.5-程序化天空与IBL环境光照重构`](13.5-程序化天空与IBL环境光照重构/README.md) ｜ [施工计划](13.5-程序化天空与IBL环境光照重构/施工计划：程序化天空与IBL环境光照重构.md)
  - [`13.6-屏幕空间AO与反射管线重构`](13.6-屏幕空间AO与反射管线重构/README.md) ｜ [施工计划](13.6-屏幕空间AO与反射管线重构/施工计划：屏幕空间AO与反射管线重构.md)
  - [`13.7-后处理全链与UI渲染底层重构`](13.7-后处理全链与UI渲染底层重构/README.md) ｜ [施工计划](13.7-后处理全链与UI渲染底层重构/施工计划：后处理全链与UI渲染底层重构.md)
  - [`13.8-场景机制与资产流送上传链重构`](13.8-场景机制与资产流送上传链重构/README.md) ｜ [施工计划](13.8-场景机制与资产流送上传链重构/施工计划：场景机制与资产流送上传链重构.md)
  - [`13.9-帧编排录制主干与观测统计重构`](13.9-帧编排录制主干与观测统计重构/README.md) ｜ [施工计划](13.9-帧编排录制主干与观测统计重构/施工计划：帧编排录制主干与观测统计重构.md)
  - [`13.10-调试界面与BRP远程通道重构`](13.10-调试界面与BRP远程通道重构/README.md) ｜ [施工计划](13.10-调试界面与BRP远程通道重构/施工计划：调试界面与BRP远程通道重构.md)
  - [`13.11-全仓卫生收口与双场景全量核销`](13.11-全仓卫生收口与双场景全量核销/README.md) ｜ [施工计划](13.11-全仓卫生收口与双场景全量核销/施工计划：全仓卫生收口与双场景全量核销.md)
- **前序标杆与规范底座**：
  - [原 12.5 全量整理重构优化（已升格转入本步）](../12-架构解耦与体验性能优化/12.5-全量整理重构优化/README.md)
  - [12.1 feature 模块架构与控制面导读](../12-架构解耦与体验性能优化/12.1-feature模块解耦/feature模块架构与控制面导读.md)、[12.3 SCGI 全局光照功能流程导读](../12-架构解耦与体验性能优化/12.3-SCGI全量优化/SCGI全局光照功能流程导读.md)、[12.4 阴影全量优化施工计划](../12-架构解耦与体验性能优化/12.4-阴影全量优化/施工计划：阴影全量优化.md)
  - [AI 代码生成规范](../../../rules/代码生成规范.md)、[System 错误处理规范](../../../rules/System错误处理规范.md)、[测试规范与方式](../../../rules/测试规范与方式.md)、[画面功能视觉验证](../../../rules/画面功能视觉验证.md)
