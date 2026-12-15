# 施工计划：可见性链与 GBuffer 几何管线重构

> 所属步骤：[步骤 13：全项目分模块重构](../README.md) ｜ 段入口：[13.3 README](README.md) ｜ 总纲：[施工计划：全项目分模块重构总纲](../施工计划：全项目分模块重构总纲.md)
> 状态：✅ 收官（2026-12-15，四组代码提交与双场景验收全部完成，详见 [13.3 README](README.md) 与 `13.3.1`～`13.3.4` 施工记录）

**一句话说明**：本计划规划按四层标杆重构 `passes/visibility/`（9 文件 + 4 `.wgsl`）与轻量主几何 `passes/gbuffer/`（4 文件 + 2 `.wgsl`），并由 `VisibilityGpu::prepare` 收回 `driver/prepare/{culling,lod,indirect}` 约 420 行下沉逻辑：解剖 847 行 `hiz.rs`、依 D3 从半分辨率起建 Hi-Z 金字塔消除 75% 死显存与 `read_hiz_census` 垃圾回读、修复 `OcclusionVerdict` 优先级反转与关闭面板每帧 1.2 MiB 扫描、优化 `probe_occlusion_entries` 为按 mip 缓存回读、收窄 3 处冗余 `VERTEX_SHADER` 屏障，同时令 `gbuffer` 复用 36B 顶点模板、升级静态采样器、提供 `GBufferFrameDraw` 并清除失真 `32B` 注释；本段完整保留全部 GPU-Driven 算法语义与对 `Shadow` 的 `frustum_planes`/`aabb_visible` 契约。

---

## 1. 覆盖范围与现役问题实证

覆盖目标：`src/render/passes/visibility/`（9）、`src/render/passes/gbuffer/`（4）、`src/driver/render_loop/prepare/{culling,lod,indirect}`（4，~420L）、6 个 `.wgsl`（实证见[全量源码诊断报告 §3.3](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)）。

### 1.1 `passes/visibility/` 与 `driver/prepare/{culling,lod,indirect}` 现役问题
- **`hiz.rs`（847L = 735L 生产 + 111L 测试）**：超大单文件混合了金字塔目标、归约管线、手写 `pyramid_barrier`（`:688`，未复用 `ImageBarrier::with_range`）与散落在 L73 的 `#[cfg(test)]` 辅助函数；`HizPyramid.initialized` 状态在 `record_reduction` 录制阶段就被提前改写而非提交后发布。
- **Hi-Z Level 0 占 75% 死显存且污染回读**：当前金字塔按全分辨率创建 mip 0（占整个金字塔 **75% VRAM**），实际降采样直接从全分辨率 depth 写向 mip 1，导致 mip 0 从不被写入，而 `read_hiz_census` 却读取未初始化的 mip 0 产生垃圾数据。
- **`driver/prepare/{culling,lod,indirect}` 420 行滞留与 5 项缺陷**：
  1. `occlusion.rs:54-74 vs 139-151`：`OcclusionVerdict` 与 `FrameTrace` 判定分支优先级写反，导致诊断面板与实际执行帧迹互相矛盾；
  2. 跳帧路径刚 `fill_u32` 清缓冲就立刻触发 `read_ring` 读取无效数据；
  3. 即使调试面板完全关闭，每帧仍在 CPU 侧扫描 1.2 MiB 剔除/遮挡/LOD 环统计（配合 `13.2` 迁 `DeviceStorage` 必须彻底改为按需回读）；
  4. `cull.rs:206`、`occlusion.rs:227`、`lod.rs:231` 三处屏障冗余包含 `VERTEX_SHADER` 阶段掩码（下游仅 `DRAW_INDIRECT`/`COMPUTE` 消费）；
  5. `visibility_port.rs:186-237` `probe_occlusion_entries` 对每个待测实体都触发一次完整 GPU 回读停顿（N 次 `wait_idle`），而非按 mip 级缓存一次读回。
- **历史残余**：`cull.rs` 遗留 4 处已失效旧阴影注释与死方法 `main_cull`；可见性链路含 5 处死 `#[derive(Resource)]`。

### 1.2 `passes/gbuffer/` 现役问题
- 每次 resize 重新创建静态不变的 `Sampler` 与整个 `DescriptorPool`；
- 与 `transparent` 重复 80 行 36B 4 属性顶点输入配置；
- `gbuffer_pipeline.rs:6,156` 注释与运行期日志仍错误打印 `32B` 顶点步长（实际 36B）；
- 缺少 `GBufferFrameDraw` 与 `gbuffer_images(slot)` 统一出口，导致 `record_frame.rs` 3 次手工罗列 4 张 MRT 图像，且 `PostInput.gbuffer` 越界直抓 G-Buffer 句柄；
- 2 处死 `#[derive(Resource)]`；`gbuffer_write.wgsl:83,88` 残留步骤号注释。

---

## 2. 目标模块与目录结构

- `src/render/passes/visibility/`（标准四层）：
  - `mod.rs`（名片 + 窄门面，稳定重导出 `cull::{frustum_planes,aabb_visible}` 给 `passes/shadow`）
  - `visibility_gpu.rs`（`VisibilityStage` + `VisibilityGpu` 含 `prepare`/`resize`/`on_submitted`）
  - `config/{cull,occlusion,lod,indirect}.rs`（配置、门控判定纯逻辑与单测，含修复后的统一 `OcclusionVerdict`）
  - `resources/hiz_pyramid.rs`（半分辨率起建金字塔目标与 mip 视图，依 D3）
  - `passes/{cull,occlusion,lod,indirect,hiz_reduce,scheduler}.rs`（各 pass 录制、复用 `ImageBarrier::with_range`、收窄屏障掩码）
  - `port/{cull_port,hiz_port,lod_port}.rs`（强类型控制面，按 mip 缓存的 `probe_occlusion_entries` 与有效 `read_hiz_census`）
- `src/render/passes/gbuffer/`（轻量模块，依 `§2.1` 省略空目录）：
  - `mod.rs` + `gbuffer_gpu.rs`（`GBufferStage`/`GBufferGpu`，进程级静态 `Sampler` + resize 时 `reset_descriptor_pool` 复用池 + `gbuffer_images(slot)`）
  - `resources/gbuffer_targets.rs`（`GBUFFER_SAMPLED_SET_DESC` 契约保持不变）
  - `passes/{gbuffer_pipeline,frame_draw}.rs`（复用 `13.1` 36B 顶点管线模板 + `GBufferFrameDraw`）
- `src/driver/render_loop/prepare/{culling,lod,indirect}.rs`：收敛为薄壳（总计从 ~420 行压至 <120 行）。

---

## 3. 分任务施工拆解

### `13.3.1` 按四层骨架重组 `passes/visibility/` 与解剖 847 行 `hiz.rs`
1. 将 `hiz.rs` 拆为 `resources/hiz_pyramid.rs` 与 `passes/hiz_reduce.rs`；把 L73 的 `#[cfg(test)]` 函数收进 `#[cfg(test)] mod tests`；用 `ImageBarrier::with_range` 替换 `:688` 手写 `pyramid_barrier`。
2. 把 `HizPyramid.initialized` 的置位从 `record_reduction` 迁至 `VisibilityGpu::on_submitted(slot)`，与 GI/Shadow 的提交后发布语义对齐。
3. 依 D3 将 Hi-Z 金字塔起点改为半分辨率 `max(w/2, 1) × max(h/2, 1)`，同步对齐 `hiz_reduce.wgsl` 与 `occlusion_cull.wgsl` 的 mip 索引（所有 `mip` 偏移 `-1`，并保留数学完全等价的采样坐标单测），立省 75% 金字塔显存并消除未写 mip 0。
4. 其余 `cull`/`occlusion`/`lod`/`indirect` 按 `config/` 与 `passes/` 归位，清理 `cull.rs` 4 处旧阴影注释、死 `main_cull` 与 5 处死 `#[derive(Resource)]`。

### `13.3.2` `VisibilityGpu::prepare` 收回 420 行 driver 准备逻辑并修 5 项缺陷
1. 把 `driver/prepare/{culling,lod,indirect}` 中的门控判定、UBO/push 打包与统计采样迁入 `VisibilityGpu::prepare`，`driver` 侧只保留 ECS 资源提取与调用入口。
2. 统一 `OcclusionVerdict` 优先级决策函数，`OcclusionDiagnostics` 与 `FrameTrace` 同源消费，彻底消除 `:54-74 vs :139-151` 矛盾并补单测。
3. 修复跳帧路径：当本帧跳过遮挡/剔除时直接返回，绝不在 `fill_u32` 之后紧接读回。
4. 按需诊断门控：仅在诊断面板打开或显式 BRP 请求时执行 GPU→CPU 回读，常态下完全消除每帧 1.2 MiB CPU 扫描。
5. 将 `cull.rs:206`、`occlusion.rs:227`、`lod.rs:231` 三处屏障目的阶段收窄为真实的 `COMPUTE_SHADER | DRAW_INDIRECT`（移除冗余 `VERTEX_SHADER`）。

### `13.3.3` 优化 `visibility_port` 与 `read_hiz_census`
1. 拆分 `port/{cull_port,hiz_port,lod_port}.rs`（或清晰子文件），均返回强类型结构与 `PortError`。
2. 重写 `probe_occlusion_entries`（`visibility_port.rs:186-237`）：先按目标 mip 级对请求分组，每个涉及的 mip 仅做一次 GPU 读回并缓存到局部 `HashMap<u32, Vec<f32>>`，将 N 次全 GPU 停顿降至最多 `mip_count` 次。
3. 核对 `read_hiz_census` 与半分辨率 Hi-Z mip 0 对齐，确保读回值全部来自真实写入的深度最小/最大值。

### `13.3.4` 重构轻量模块 `passes/gbuffer/` 并提供 `GBufferFrameDraw`
1. 重组 `passes/gbuffer/` 为 `gbuffer_gpu.rs` + `resources/gbuffer_targets.rs` + `passes/{gbuffer_pipeline,frame_draw}.rs`，删除 2 处死 `#[derive(Resource)]`。
2. 把静态 `Sampler` 提升至 `GBufferGpu` 进程级（仅在初始化创建一次），resize 时仅重置 `DescriptorPool` 与重建 color/depth target，不再重复创建采样器与销毁池。
3. `gbuffer_pipeline.rs` 切换使用 `13.1` 共享 36B 4 属性顶点管线构建器；订正 `:6,156` 失真 `32B` 注释与日志为 `36B`；清理 `gbuffer_write.wgsl:83,88` 步号。
4. 提供 `GBufferFrameDraw` 与 `gbuffer_images(slot)`，收敛 `record_frame.rs` 的 3 处重复罗列，并准备与 `PostInput.gbuffer` 解耦接口（配合 `13.7`/`13.9` 收尾）。

---

## 4. 判定线草案

1. `visibility` 全部单测（含新增 `OcclusionVerdict` 优先级一致、半分辨率 Hi-Z mip 映射、跳帧不读回、`probe_occlusion_entries` 缓存复用单测）全绿。
2. 静态核查确认 `passes/shadow` 引用 `visibility::cull::{frustum_planes,aabb_visible}` 编译零警告、语义零变化。
3. Sponza 与 Emerald Square 开启遮挡剔除、LOD、线框/调试可视化自检通过；Hi-Z 金字塔显存实测下降 ~75%；关闭调试面板时 CPU 剔除准备耗时不升高甚至下降。
4. `gbuffer_pipeline.rs` 无 `32B` 错误文案，`gbuffer_targets` resize 10 次后无 sampler/pool 泄漏；Validation Layer + SyncVal 零 VUID。
5. `cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿。

---

## 5. 边界（本段明确不做）

- 不改视锥平面提取算法、Hi-Z 保守包围盒投影公式与 LOD 迟滞门限曲线。
- 不改 `GBUFFER_SAMPLED_SET_DESC` 绑定槽号（避免冲击 `lighting`/`ssao`/`reflection`/`gi` 全部下游着色器）。
- 不在本段重写 `record_frame.rs` 的整体结构（仅对齐 `GBufferFrameDraw` / `VisibilityGpu` 调用点，整帧编排重构在 `13.9` 完成）。

---

## 6. 待拍板点

- 关联 [总纲 D3](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认)：确认将 Hi-Z 金字塔起点改为半分辨率 `max(w/2, 1)` 以消除 75% 死显存与 `read_hiz_census` 垃圾回读。

---

## 7. 风险与回退

- **风险**：半分辨率 Hi-Z 修改 mip 索引 `-1` 若某处采样忘记同步减 1，会导致遮挡剔除误剔或漏剔。
- **应对**：为 mip 索引映射补写全分辨率区间 `[1..=4096]` 单元测试，并通过 Sponza 强遮挡机位（柱廊后物体）执行 `occlusion_cull` 开关 A/B 读图与 `probe_occlusion_entries` BRP 对照验收。
- **回退**：Hi-Z 半分辨率优化独立成 commit，若极端分辨率下出现保守性误差可单 commit 回退而不影响四层重组与其余缺陷修复。

---

## 8. 参考材料

- [全量源码诊断报告 §3.3](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [AI 代码生成规范](../../../../rules/代码生成规范.md)
