# 步骤 11：代码学习和结构优化

对应[执行路线图](../学习目标实现步骤.md)。本 README 是步骤索引与材料目录；各段任务面板在段目录 README（开工时立），段施工计划随段立案入段目录。

**目的**：步骤 9、10 连续交付 SCGI 与屏幕空间效果之后，`ash_renderer` 里积下一批结构债——同一个 `GpuBuffer` 类型装着不同更新策略、读代码时无法从字段类型分辨"单份常驻"与"每帧 N 份"；同一文件里寄居着多个共享类型；`resident` 里工具、通用常驻表与某个功能的表混装。本步在功能段之间做回填：不改渲染结果，把物理份数收成可辨识的类型、把共享类型拆成独立文件、把工具下沉到底层、把功能自己的表搬回它的功能模块，让"看目录和类型就知道谁依赖谁"成立。

**一句话说明**：本步把 `GpuBuffer` 按物理份数分成"每帧 N 份环"与"单份常驻"两类可辨识类型，调用点靠 `Deref` 零改动；把既有文件里捆绑的多个共享类型按《代码生成规范》§2.2「一类型一文件」拆成"目录 + 重导出"（只搬不改）；再把 `resident` 按《代码生成规范》§2.1 分三层——纯转换工具下沉 `core`（含新增 `core/asset/`），通用常驻资源留在 `resident`，GI 表搬回 `passes/gi`，BCn 烘焙与磁盘缓存等资产上传业务搬进 `driver` 并收窄可见性，跨模块的布局登记清单与契约测试另立 `registry`。本步不封装 descriptor set、不把写入协议与 fence 纪律编码进类型、不合并或重命名既有类型、不改渲染结果与 BRP 契约；追加的 11.7 另把 7 处"`get_*_memory_requirements` → `find_type` → `allocate_memory` → `bind_*_memory` → 失败回收"的重复代码收成 `render/core/device/buffer/allocation/` 下的公共件，并修掉 `passes/ibl/environment.rs` 绑定失败漏 `free_memory` 的显存泄漏，只收敛构造期回滚，不引入通用 RAII guard 家族、不动既有 `Drop`。

**当前状态：11.1 ✅ 收官（2026-12-03）**——判定线①～④、⑥、⑦全过；⑤运行对照未测（运行中的开发实例占住 `target/debug/ash_renderer.exe`，已记录施工前读数作对照），详见[段 README](11.1-GPUBuffer封装/README.md)与[判定线核销](11.1-GPUBuffer封装/11.1.3-判定线核销.md)。**11.2 ✅ 收官（2026-12-04，分支 `goal/11.2`）**——8 片改写与失真订正完成（81 文件 +447/−463），判定线 7 条全过，见[段 README](11.2-注释版本号清理/README.md)。**11.3 ✅ 收官（2026-12-04，分支 `goal/11.3`）**——本次交付 13 个文件（含 ≥2 类型文件 84 → 71），基线类型名零丢失；其余 71 个候选未拆，清单见[段 README](11.3-共享类型拆文件/README.md)与 [11.3.3](11.3-共享类型拆文件/11.3.3-分片迁移记录.md)，留待后续批次。**11.4 ⬜ 已立案（2026-12-04 用户增补；同日重新计划）**，未开工，见[段 README](11.4-resident与layout结构优化/README.md)。**11.5 ⬜ 已立案（2026-12-04 用户增补）**，未开工，见[段 README](11.5-Light代码优化/README.md)。**11.6 ⬜ 已立案（2026-12-04 用户增补）**，未开工，见[段 README](11.6-文件命名审查/README.md)。**11.7 ⬜ 已立案（2026-12-04 用户增补）**，未开工，见[段 README](11.7-内存分配绑定公共件/README.md)。**11.8 ⬜ 已立案（2026-12-07 用户增补；D1～D4 已拍板）**，未开工，见[段 README](11.8-SCGI静态收敛跳过/README.md)。

## 施工顺序

| 段 | 文件夹 | 范围（即各段一句话说明的占位） | 状态 |
|---|---|---|---|
| 11.1 | [`11.1-GPUBuffer封装`](11.1-GPUBuffer封装/README.md) | 新增 `FrameRings`（`MAX_FRAMES_IN_FLIGHT` 份帧槽环）与 `ResidentBuffer`（单份常驻）两个类型，替换 39 处帧槽环字段与 11 处单份常驻字段，调用点靠 `Deref` 零改动；不封装 descriptor set、不表达写入协议与 fence 纪律、不改渲染结果 | ✅ 收官（2026-12-03；判定线⑤运行对照未测） |
| 11.2 | [`11.2-注释版本号清理`](11.2-注释版本号清理/README.md) | 按《代码生成规范》§3 全量校验 `ash_renderer` 的 `.rs` 注释，删版本号前缀（如"10.3 SSR："）、段文档指针、日期、排障编号与演进叙事，只留当前代码状态；由多个 SubAgent 分片并行、主 Agent 统一口径与抽验合并；不改代码/WGSL/布局/BRP | ✅ 收官（2026-12-04；81 文件 +447/−463，判定线 7 条全过） |
| 11.3 | [`11.3-共享类型拆文件`](11.3-共享类型拆文件/README.md) | 把既有文件里捆绑的多个顶层共享类型按《代码生成规范》§2.2「一类型一文件」拆成"目录 + `mod.rs` 重导出"，旧导入路径不变；由多个 SubAgent 分片并行搬运、主 Agent 抽验合并；只搬不改、不合并/重命名类型、不改 WGSL/布局/BRP | ✅ 收官（2026-12-04；交付 13 个文件，其余 71 个未拆留待后续） |
| 11.4 | [`11.4-resident与layout结构优化`](11.4-resident与layout结构优化/README.md) | 把 `resident` 按《代码生成规范》§2.1 分三层：`SlotAllocator`、采样器键、`image_spec`/`mesh_convert` 下沉 `core`（新增 `core/asset/`），GI 表 `surface_cache.rs` 回 `passes/gi/table.rs`，BCn 烘焙与磁盘缓存搬 `driver/assets/` 并收窄为 `pub(in crate::driver)`，`layout_registry`/`layout_contract_tests` 进 `render/registry/`；`instance_table`（1021 行）留 `resident`，`render/ray_tracing` 不求交器不动、只补目录表一行；允许改路径/`mod`/模块说明/可见性（放宽“只搬不改”），不改类型/字段/方法体/WGSL/布局 | ⬜ 已立案（2026-12-04 用户增补；同日重新计划） |
| 11.5 | [`11.5-Light代码优化`](11.5-Light代码优化/README.md) | 把 `LightStore` 合成进 `LightClusterTable` 当私有字段（b1 句柄不再外传），`LightRecord` 与 `LIGHT_*` 常量拆成 `light_record.rs`，删 `new`/`rebuild` 的 `light_buffers` 形参，`ClusterInput` 两个 `ResMut` 收一个，GI 与四个 BRP 方法改走 `spawn_light`/`write_light_dirty` 一类转发方法；不改 WGSL/`LightRecord` 64B 布局/BRP 方法名与渲染结果，不接管方向光上分簇 | ⬜ 已立案（2026-12-04 用户增补；D1/D2 已拍板） |
| 11.6 | [`11.6-文件命名审查`](11.6-文件命名审查/README.md) | 把 `ash_renderer` 全部 285 个 `.rs` 文件名与文件实际职责逐一对表，改名两类：名不符实的（如 `core/device/ray_tracing.rs` 实为能力门，应叫 `ray_tracing_support.rs`）与简写丢可读性的（如 `buffer/allocation/contract.rs`/`handle.rs`/`role.rs` 应叫 `memory_contract.rs`/`buffer_handle.rs`/`buffer_role.rs`）；多个 SubAgent 按顶层模块分片并行审查、主 Agent 统一口径与合并；只改文件名、`mod`/`use` 与源扫描 `include_str!` 路径，不拆/不搬/不合、不改内容语义/WGSL/布局/BRP | ✅ 收官（2026-12-04；37 项改名，判定线①～⑥ 全过、⑦运行期未测） |
| 11.7 | [`11.7-内存分配绑定公共件`](11.7-内存分配绑定公共件/README.md) | 把 7 处“`get_*_memory_requirements` → `find_type` → `allocate_memory` → `bind_*_memory` → 失败回收”的重复代码收成 `render/core/device/buffer/allocation/` 下的公共件，替换 3 份 `create_bound_memory` 副本与 4 处内联块，并修掉 `passes/ibl/environment.rs` 绑定失败漏 `free_memory` 的显存泄漏；不引入通用 RAII guard 家族、不改既有 44 处 `Drop`、不改类型/WGSL/布局/BRP 与渲染结果 | ⬜ 已立案（2026-12-04 用户增补；依赖 11.4 收官） |
| 11.8 | [`11.8-SCGI静态收敛跳过`](11.8-SCGI静态收敛跳过/README.md) | 在 `prepare_gi` 加静态/收敛门控状态机（相机静止 + 无脏集 + 收敛），静态收敛时整链跳过（D1 已定）、按可配 N 帧强制刷新，跳过时保持历史连续不断裂；只加调度层、不改 WGSL 算法与画面质量，不含 9.11 估计链对齐 | ⬜ 已立案（2026-12-07 用户增补；D1～D4 已拍板） |

## 判定线与验收口径

- 段级判定线草案见[11.1 段施工计划](11.1-GPUBuffer封装/施工计划：GPUBuffer封装.md) §4；[11.2 段施工计划](11.2-注释版本号清理/施工计划：注释版本号清理.md) §4（7 条，核心是“只动注释、版本号删净、坑点零丢失”）；[11.3 段施工计划](11.3-共享类型拆文件/施工计划：共享类型拆文件.md) §4（7 条，核心是“只搬不改、类型清单守恒、旧导入路径可用”）；[11.4 段施工计划](11.4-resident与layout结构优化/施工计划：resident与layout结构优化.md) §4（7 条，核心是“依赖分层三向成立、BRP 契约逐字段一致”；同日按现役代码复扫为 57 管线 / 33 set / 17 契约测试）；[11.5 段施工计划](11.5-Light代码优化/施工计划：Light代码优化.md) §4（7 条，核心是“b1 托管权内收、数据布局逐字节不变、BRP 契约逐字段不变”）；[11.6 段施工计划](11.6-文件命名审查/施工计划：文件命名审查.md) §4（7 条，核心是“只动文件名与路径、测试与类型清单守恒、旧模块名零残留、简写项已还原”）；[11.7 段施工计划](11.7-内存分配绑定公共件/施工计划：内存分配绑定公共件.md) §4（7 条，核心是“副本清零、泄漏闭合、Drop 与调用点语义不变”）。
- 本步全部段的第一判定线是**零行为变化**：`cargo test -p ash_renderer --lib` 全过、`cargo clippy -p ash_renderer` 零新增 warning、帧循环与 BRP 读数不变；11.2、11.3、11.4 与 11.6 都不进二进制，运行期读数不适用，分别以“只动注释行”“类型清单守恒 + 导入路径不变”“依赖分层 + BRP 契约逐字段一致”“只在 `mod`/`use`/`include` 行改动 + 测试名清单守恒”的结构性核对代替；11.5 改的是 ECS 资源形态与内部签名，BRP 契约不变但需一组 `light_spawn → light_stats → cluster_census` 读数比对；11.7 改的是构造期内存分配代码，进二进制但语义等价，以 lib 测试与 clippy、`git grep` 计数与 `passes/ibl/environment.rs` 绑定失败路径走查代替运行读数。
- **11.8 是本步唯一的运行期性能段**，判定线不是“零行为变化”，而是“静态收敛帧视觉等价（逐像素 diff 落噪声内、不靠降采样）+ 动态路径不触发跳过且质量不降 + 历史连续不断裂 + 静态收敛下省回目标耗时”，草案见[11.8 段施工计划](11.8-SCGI静态收敛跳过/施工计划：SCGI静态收敛跳过.md) §4（8 条）。
- 通用口径沿用[路线图 §统一验收与性能口径](../学习目标实现步骤.md)：计数分开、条件固定、指标成组。

## 边界（步骤级）

- 不封装 `vk::DescriptorSet`：descriptor set 归 descriptor pool 所有、每帧一套、被多个 buffer 共享，任何单块 buffer 的类型都无权持有它（依据见 11.1 计划 §1）。
- 不把"谁写 / 写前是否等 fence"编码进类型——那是写入协议维度，41 处字段全部要改类型参数，收益低于成本；仍按三处判定法（声明类型 / 描述符绑定 / 写入调用点）读代码。
- 只分类"帧槽环"与"单份常驻表"两类；动态容器（如 `BlasRegistry::scratch_graveyard`）与一次性中间产物继续保持裸 `GpuBuffer`。
- 不引入新依赖、不改任何 WGSL、不改 UBO/记录布局、不改 BRP 方法名与参数语义。
- 11.2 的口径就是现行《[代码生成规范](../../../rules/代码生成规范.md)》§3（不另立规则），只覆盖 `.rs` 注释，不覆盖 WGSL 注释、日志字符串与 `.agents/docs/` 历史文档。
- 11.3 只改文件归属（按《[代码生成规范](../../../rules/代码生成规范.md)》§2.2）：不改类型名/字段/方法体，不改注释（归 11.2）与 WGSL/布局/BRP。Table 单数化（`InstanceTables→InstanceTable`、`SurfaceCacheTables→SurfaceCacheTable`、`LightClusters→LightClusterTable`、`LightTable→LightStore`）已于 2026-12-03 就地执行（11.3 基线用新名）；剩余 `LightStore` 合成进 `LightClusterTable` 的合并另立段。
- 11.4 只改文件居住位置（《[代码生成规范](../../../rules/代码生成规范.md)》§2.1）：不改类型名/字段/方法体/`static` 声明本体，不改 WGSL/布局/BRP。按 2026-12-04 用户裁定放宽“只搬不改”，允许改 import 路径、`mod` 声明、模块说明与可见性收窄（逐项边界见段计划 §6-D7）。`MeshPool` 是通用 mesh 驻留池，留在 `resident`，不因其被上传链使用而搬进 `driver`；`instance_table`（1021 行）同样留在 `resident`；`render/ray_tracing`（求交器注册表）本段不搬，只在 `render/mod.rs` 目录表补一行。本段不接管 `LightStore` 合成进 `LightClusterTable`（见段计划 §6-D1）。D2/D2'/D6/D7 已在同日重新计划中定稿，11.4.1 只复核不重论证。
- 11.5 是结构合并、不是搬迁：允许 `LightClusterTable` 加私有字段、改 `new`/`rebuild` 签名与增转发方法；`LightRecord` 与 `LIGHT_*` 常量拆成 `light_record.rs`（记录契约归契约文件），转发方法统一带 `light` 前缀；不改 `LightRecord` 字段与 64B 打包、不改三个声明 `array<LightRecord>` 的 WGSL、不改 BRP 方法名与返回字段、不改 `LightLedger` 脏行策略、不给方向光上分簇。
- 11.6 只改文件名与路径：允许 `git mv`、改 `mod`/`use`、`include_str!("*.rs")` 路径与代码内文件名指针 token；改名覆盖两类——名不符实（如 `ray_tracing.rs` 实为能力门）与简写丢可读性（`contract.rs`/`handle.rs`/`role.rs` 还原为 `memory_contract.rs`/`buffer_handle.rs`/`buffer_role.rs`），只还原被砍掉限定词的碎片名，不展开 `gi`/`ssao`/`ssr`/`lod`/`blas`/`tlas` 等领域通行缩写；不拆文件（11.3）、不搬位置（11.4）、不合并类型（11.5），不改类型名/字段/方法体/注释散文/日志与错误字符串，不改 WGSL/.png/`Cargo.toml`/BRP 方法名与 JSON 字段。跨层同名默认用语义后缀消歧，同一概念不同层可保留同名但须在清单记录理由；`render` 片建议等 11.4、11.5 收官后再动。
- 11.7 只收敛“分配 + 绑定 + 失败回收”这段构造期代码：**不引入通用 RAII guard 家族、不引新依赖**（`scopeguard` 等），不改既有 44 处 `impl Drop`，不封装 descriptor set，不改类型/字段/方法体语义/WGSL/布局/BRP。公共件落 `render/core/device/buffer/allocation/`，依赖 11.4 收官后的目录形态；`render/core/device/readback.rs` 已由 `OneShotReadback` 的 `Drop` 兜底，不改。
- 11.8 是步骤 11 **唯一的运行期性能段**，与其它段的“零行为变化”不同：它只加“静态/收敛门控 + 每 N 帧按需刷新”的调度层（决定本帧录不录某段 GI），不改 WGSL 算法/布局/BRP 方法名与字段语义；判定线为“静态收敛帧视觉等价 + 动态不降质量 + 历史连续不断裂 + 省回耗时”。**不接管 9.11 估计链数值对齐（B1–B10）与自发光容量扩容**；自发光增量（B10，Unity 做法）仅在 11.8.1 实测证明 `emissive_build` 显著时才作为可选子任务纳入（D4）；门控仅在“相机静止 + 无脏集 + 收敛”三条件同时成立时跳过，任一破立即全量跑，不退化为关 GI。

## 材料

- [11.1 段施工计划：GPUBuffer 封装](11.1-GPUBuffer封装/施工计划：GPUBuffer封装.md)（2026-12-03 用户增补立案；判定点与 39+11 处替换清单，✅ 收官）。
- [11.1 段 README（任务面板）](11.1-GPUBuffer封装/README.md)、施工记录 [11.1.1 FrameRings](11.1-GPUBuffer封装/11.1.1-FrameRings.md) / [11.1.2 ResidentBuffer](11.1-GPUBuffer封装/11.1.2-ResidentBuffer.md) / [11.1.3 判定线核销](11.1-GPUBuffer封装/11.1.3-判定线核销.md)、[类型分类流程导读](11.1-GPUBuffer封装/11.1-类型分类流程导读.md)。
- [11.2 段施工计划：注释版本号清理](11.2-注释版本号清理/施工计划：注释版本号清理.md)（2026-12-03 用户增补立案，✅ 收官；实测候选量、分流表与 SubAgent 分片规划）、[11.2 段 README（任务面板）](11.2-注释版本号清理/README.md)、施工记录 [11.2.1 候选口径与清单](11.2-注释版本号清理/11.2.1-候选口径与清单.md) / [11.2.2 分片改写记录](11.2-注释版本号清理/11.2.2-分片改写记录.md) / [11.2.3 判定线核销](11.2-注释版本号清理/11.2.3-判定线核销.md)。
- [11.3 段施工计划：共享类型拆文件](11.3-共享类型拆文件/施工计划：共享类型拆文件.md)（2026-12-03 用户增补立案，✅ 收官；实测 84 个候选文件、迁移形态与分片规划）、[11.3 段 README（任务面板）](11.3-共享类型拆文件/README.md)、施工记录 [11.3.1](11.3-共享类型拆文件/11.3.1-口径与候选清单.md) / [11.3.2 绑定与设备层试点](11.3-共享类型拆文件/11.3.2-绑定与设备层试点.md) / [11.3.3 分片迁移](11.3-共享类型拆文件/11.3.3-分片迁移记录.md) / [11.3.4 判定线核销](11.3-共享类型拆文件/11.3.4-判定线核销.md)。
- [11.4 段施工计划：resident 与 layout 结构优化](11.4-resident与layout结构优化/施工计划：resident与layout结构优化.md)（2026-12-04 用户增补立案，⬜ 已立案；同日按 11.2、11.3 收官后的现役代码重新计划：resident 三层混装实测、工具/转换/业务/表的引用点清单、可见性收窄方案（`instance_table` 留 `resident`、`ray_tracing` 不搬）、目标目录形态、两个登记清单文件的归位方案；现役登记清单 57 管线 / 33 set / 17 契约测试）、[11.4 段 README（任务面板）](11.4-resident与layout结构优化/README.md)。
- [11.5 段施工计划：Light 代码优化](11.5-Light代码优化/施工计划：Light代码优化.md)（2026-12-04 用户增补立案，⬜ 未开工；实测 `LightStore` 与 `LightClusterTable` 的引用点清单、b1 句柄外露证据、目标形态与 BRP 契约核对方案）、[11.5 段 README（任务面板）](11.5-Light代码优化/README.md)。
- [11.6 段施工计划：文件命名审查](11.6-文件命名审查/施工计划：文件命名审查.md)（2026-12-04 用户增补立案，⬜ 未开工；284 文件实测、27 个重名与 5 处 `include_str!("*.rs")` 源扫描清单、9 片分片规划、名不符实与简写还原两类改名、判定线草案）、[11.6 段 README（任务面板）](11.6-文件命名审查/README.md)。
- [11.7 段施工计划：内存分配绑定公共件](11.7-内存分配绑定公共件/施工计划：内存分配绑定公共件.md)（2026-12-04 用户增补立案，⬜ 未开工；7 处分配+绑定重复实测、3 份 `create_bound_memory` 副本与 4 处内联、`environment.rs` 泄漏证据、公共件落点与 D1～D4）、[11.7 段 README（任务面板）](11.7-内存分配绑定公共件/README.md)。
- [11.8 段施工计划：SCGI 静态收敛跳过](11.8-SCGI静态收敛跳过/施工计划：SCGI静态收敛跳过.md)（2026-12-07 用户增补立案，⬜ 未开工；含 BRP 15702 A/B 与分辨率诊断、现役逐 pass 门控表（`scrolling`/`defrag` 已门控）、Unity 无整链跳过而有的自发光增量 B10、三信号门控与 D1～D4）、[11.8 段 README（任务面板）](11.8-SCGI静态收敛跳过/README.md)。
- [CPU 与 GPU 异步访问：三种存储与更新策略](../../笔记/资源更新与流送/CPU与GPU异步访问：三种存储与更新策略.md)：三种策略的定义、Vulkan 形态与"先看三处再自问四句"的定位法。
- [02 Volume 与 cell 格子系统](../../笔记/SCGI/02-Volume与cell格子系统.md)：SCGI 表结构形态与生命周期，`surface_cache.rs` 同时含单份与 N 份两种字段的实例。
