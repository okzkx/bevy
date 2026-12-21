# 施工计划：后处理全链与 UI 渲染底层重构

> 所属步骤：[步骤 13：全项目分模块重构](../README.md) ｜ 段入口：[13.7 README](README.md) ｜ 总纲：[施工计划：全项目分模块重构总纲](../施工计划：全项目分模块重构总纲.md)
> 状态：⬜ 已立案（2026-12-15，纯文档，零代码改动）

**一句话说明**：本计划规划把全仓最厚重的平铺目录 `passes/post/`（4,632 行、11 文件、45 共享类型）拆解为标准四层自治模块并补齐 12.1 遗漏的全套强类型 `port/` 与 `POST_PARAM_RANGES`，同步修复 `bloom`/`color_scope`/`exposure` 同步与显存缺陷以及 3 项经 D2 拍板的真实后处理 Bug，同时把散落各处的 UI GPU 零件整合为单一自治 `OverlayGpu` 从而彻底清除 `overlay/framework/paint.rs` 内的 `ash::vk` 越层依赖，并抽取公共 `common/color_space.wgsl`；本段不改变 ACES/Bloom/SMAA 算法路线，也不引入新依赖。

---

## 1. 覆盖范围与现役问题实证

覆盖目标：`src/render/passes/post/`（11，4,632L）、`src/render/passes/overlay/`（4）、`src/driver/render_loop/prepare/{post,overlay}.rs`（2）、`src/driver/view/grade.rs`（1）、13 个后处理/UI `.wgsl`（实证见[全量源码诊断报告 §3.7](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)）。

### 1.1 `passes/post/` 现役问题
- **同步隐患与显存错放**：
  1. `bloom.rs:606` `entry_src_stage` 漏含 `COMPUTE_SHADER`，导致与 `color_scope` 存在跨帧 WAR 竞争；
  2. `color_scope.rs:677` 从 `cmd_fill_buffer` 到 `atomicAdd` 漏 `SHADER_READ` 阶段访问位，且下方又挂一条冗余 `ComputeFragmentRead`；
  3. `color_scope.wgsl:146` 工作组共享变量 `wg_samples` 未显式清零+`workgroupBarrier()`；
  4. `exposure.rs:274` `measures`（9 KiB）误放 `BufferRole::Storage`（PCIe）；`post_gpu.rs:171` `read_exposure_state` 存在读回槽位与 fence 竞争；
  5. 生产路径残留 2 处 `.expect()`（`color_scope.rs:397`、`exposure.rs:329`）与 2 处 `#[allow(dead_code)]`（`color_grading.rs:396,470`，应入 `#[cfg(test)]`）以及 10 处死 `#[derive(Resource)]`。
- **3 项 D2 实抓行为真 Bug**：
  1. `exposure.wgsl:96-97`：`rate_brighten` 与 `rate_darken` 条件分支写反（变亮用了变暗速率，变暗用了变亮速率）；
  2. `color_grading.rs:158`：`is_neutral()` 未把 `auto_wb_gain` 纳入判断，用户手调归零时静默旁路 Auto-WB；
  3. `tod_grade.rs`：`temperature_k` 既有绝对开尔文（如 6500K）又混用偏移量纲，导致 UI 滑杆一动就破坏预设默认值。
- **结构平铺膨胀与控制面缺口**：
  - 4,632 行平铺在 11 文件里，45 个共享类型导致 `render/mod.rs` 狂吐 36 个后处理导出；
  - 12.1 漏建后处理 `port/`，迫使 `remote/features/{grading,render_settings}.rs` 膨胀至 567 行直接拼拆参数与验证；
  - `driver/prepare/post.rs`（253L）通过 `PostGpuParts` 掏出内部零件、手打 32B `SmaaInfo`，甚至每帧把 `grading_params()` 算两遍；
  - 5 处重复手写描述符池创建/分配。

### 1.2 `passes/overlay/` 越层与重复
- 缺少统一 `OverlayGpu`，`OverlayPipeline`、`UiVertexRing`、`AtlasGpu` 三个散件各自挂在 `vulkan_lifecycle.rs`；
- `overlay/framework/paint.rs` 直接 `use ash::vk` 并重复写了 2×55 行纹理上传样板；
- `overlay_pipeline.rs:262` 留有失真 `VUID-08914` 注释。

### 1.3 13 个后处理 `.wgsl` 重复与卫生问题
- Rec.709 亮度公式重复 5 遍、sRGB↔Linear 转换重复 3 遍；
- `smaa_neighborhood.wgsl:18` 声明了未使用的 `@binding(2) color_sampler`；`color_scope.wgsl:45` 残留死常量 `BINS_U32`；
- 4 个后处理 UBO 需确认与 `HOST_LAYOUT_GATE` 严格对齐；15 处步号/失真注释。

---

## 2. 目标模块与目录结构

- `src/render/passes/post/`（标准四层，单文件 `< 450` 行）：
  - `mod.rs`（名片 + 窄门面，稳定重导出 `smaa::LDR_FORMAT`；`render/mod.rs` 后链出口由 36 压至 `≤ 15`）
  - `post_gpu.rs`（`PostStage` + `PostGpu` 含 `prepare`/`resize`/`on_submitted`，删 `PostGpuParts`）
  - `config/{bloom,exposure,smaa,color_grading,tod_grade,color_scope,auto_wb,ranges}.rs`（集中 `POST_PARAM_RANGES` + `AutoWbState::update`）
  - `resources/{bloom_targets,exposure_buffers,smaa_targets,lut_resources,color_scope_buffers,pipelines}.rs`（复用 `13.1` `DescriptorPoolAlloc` 与采样器助手；统一 `LDR_FORMAT`；清 10 处死 `Resource`）
  - `passes/{bloom_pass,exposure_pass,tonemap_pass,smaa_pass,color_scope_pass,chain_draw}.rs`（`PostChainDraw` 复用 `record_fullscreen_sampled`，暴露 `record_neighborhood_with` 闭包供 `13.9` 闭环 `begin/end_rendering`）
  - `port/{bloom_port,exposure_port,smaa_port,color_scope_port,color_grading_port}.rs`（全套强类型控制面 + `PortError`，为 `13.10` 把 `remote/features/{grading,render_settings}` 567L 压至 ~85L 铺路）
- `src/render/passes/overlay/`（轻量模块，依 `§2.1` 精简）：
  - `mod.rs` + `overlay_gpu.rs`（单一自治 `OverlayGpu` 封装 `OverlayPipeline` + `UiVertexRing` + `AtlasGpu` + `upload_rgba8`/`free_texture` 纯抽象接口，零暴露 `ash::vk` 给 `overlay/framework`）
  - `resources/{atlas_gpu,ui_vertex_ring}.rs` + `passes/overlay_pipeline.rs`
- `shaders/common/color_space.wgsl`（新增：Rec.709 luma + sRGB/Linear 互转）。

---

## 3. 分任务施工拆解

### `13.7.1` 修复 `post/` 同步隐患、显存错放、`.expect()` 与 3 项 D2 真 Bug
1. **同步与 VRAM 修复（纯安全修复 commit）**：
   - `bloom.rs:606` 在 `entry_src_stage` 中补入 `vk::PipelineStageFlags::COMPUTE_SHADER` 闭合跨帧 WAR；
   - `color_scope.rs:677` 给清零→原子写屏障补 `vk::AccessFlags::SHADER_READ` 并删多余 `ComputeFragmentRead`；
   - `color_scope.wgsl:146` 显式清零 `wg_samples = 0u` 并加 `workgroupBarrier()`；
   - 按 D3 将 `exposure.rs:274` `measures`（9 KiB）迁入 `BufferRole::DeviceStorage`；
   - 修复 `post_gpu.rs:171` `read_exposure_state` 按最近已完成槽读取（无 fence 竞争）；
   - 消除 `color_scope.rs:397` 与 `exposure.rs:329` 两处生产 `.expect()`；把 `color_grading.rs:396,470` 2 处 `#[allow(dead_code)]` 移入 `#[cfg(test)]`。
2. **3 项 D2 真 Bug 修复（各自独立 commit，附单测与 A/B 证据）**：
   - `exposure.wgsl:96-97`：调正 `rate_brighten` 与 `rate_darken` 条件分支；
   - `color_grading.rs:158`：将 `auto_wb_gain` 纳入 `is_neutral()` 判定；
   - `tod_grade.rs`：统一 `temperature_k` 为明确单一量纲（与 `POST_PARAM_RANGES` 与后续 `13.10` TOD 滑杆严格对齐）并补齐边界单测。

### `13.7.2` `passes/post/`（4,632 行）四层拆解、补齐全套 `port/` 与收回 253 行 `prepare`
1. 按四层目录拆解 `passes/post/` 全部 11 文件，消除 10 处死 `#[derive(Resource)]`，统一消费 `13.1` 描述符池分配助手与统一 `LDR_FORMAT` 常量。
2. 补齐全套 5 组强类型控制面（`bloom`/`exposure`/`smaa`/`color_scope`/`color_grading`）与共享 `POST_PARAM_RANGES` 校验表，原子校验全部参数并剔除 `NaN`/`Inf`。
3. `PostGpu::prepare` 收回 `driver/prepare/post.rs`（253L）内全部 UBO 打包与 `SmaaInfo` 32B 构造（删 `PostGpuParts`），确保每帧仅计算一次 `grading_params()`；`driver/prepare/post.rs` 与 `driver/view/grade.rs` 瘦身为薄调用壳。
4. 裁剪 `render/mod.rs` 对外导出的后处理符号（36 → ≤15，阶段性过渡必要项清晰留账待 `13.9`/`13.10` 收尾）。

### `13.7.3` 建统一 `OverlayGpu` 并彻底剥离 `overlay/framework/paint.rs` 全部 `ash::vk`
1. 新建 `OverlayGpu` 统一持有 `OverlayPipeline`、`UiVertexRing`、`AtlasGpu`，对外只暴露强类型上传/更新/释放/录制方法（如 `upload_rgba8(&mut self, id, w, h, bytes)`），不透出任何 `ash::vk` 类型。
2. 简化 `vulkan_lifecycle.rs` 将原 3 个散落资源合为 1 个 `OverlayGpu`；同步剥离 `overlay/framework/paint.rs` 全部 `use ash::vk` 与 2×55 行重复上传样板（注意：仅切掉底层 Vulkan 调用，B3 顺序泄漏与缓存优化留 `13.10` 或同步顺手留干净接口）。
3. 订正 `overlay_pipeline.rs:262` 失真 `VUID-08914` 注释。

### `13.7.4` WGSL 抽取 `shaders/common/color_space.wgsl` 与 13 个后处理着色器清洁
1. 新建 `shaders/common/color_space.wgsl`，封装标准 Rec.709 亮度计算与 sRGB↔Linear 转换，替换 5 处 luma 与 3 处 sRGB 重复代码。
2. 删除 `smaa_neighborhood.wgsl:18` 死 `@binding(2) color_sampler`（同步核对布局描述符与注册表反射）与 `color_scope.wgsl:45` 死 `BINS_U32`。
3. 核对 `BloomParams`/`ExposureParams`/`ColorGradingParams`/`SmaaInfo` 全部命中 `13.0` `HOST_LAYOUT_GATE`，清理 15 处步号与失真注释。

---

## 4. 判定线草案

1. `passes/post/` 四层结构清晰、每文件 `< 450` 行、全套 `port/` 单测（含非法/NaN 参数原子拒收）全绿、`render/mod.rs` 后链出口 ≤ 15。
2. 静态 grep 确认 `src/overlay/framework/` 含 `ash::vk` 次数为 **0**，且 UI 渲染、文字、字体图集与缩略图上传在 Sponza 中全部正常显示。
3. Validation Layer + SyncVal 开启 Bloom + AutoExposure + ColorGrading + AutoWB + ColorScope + SMAA 跑连续帧与 resize **0 VUID / 0 SYNC-HAZARD**。
4. 零生产 `.expect()`、零非测试 `dead_code`、10 处死 `Resource` 全清；D2 批准的 3 项真 Bug 修复均有独立提交与实测 A/B 验收记录。
5. `cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿，Sponza/Emerald 性能持平 `13.0` 基线。

---

## 5. 边界（本段明确不做）

- 不改写 `remote/features/{grading,render_settings}.rs` 与 `overlay/pages/{post,color}.rs` 的 UI/BRP 内部大拆（本段保持接口平滑兼容，由 `13.10` 全面瘦身对接）。
- 不新增 TAA、Motion Vectors、新 Tonemap 算子或 F22 剪贴板/IME。
- 不动 `smaa::LDR_FORMAT` 实际像素格式值（保护 GI/Shadow 与交换链后链契约）。

---

## 6. 待拍板点

- 关联 [总纲 D2](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认)：确认 `exposure.wgsl` 亮暗速率反转、`color_grading` AutoWB 中性旁路、`tod_grade` 色温量纲三项真 Bug 拆独立提交一并修复。
- 关联 [总纲 D3 / D7](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认)：确认 `exposure` `measures` 迁 `DeviceStorage` 与全套强类型 `post/port`。

---

## 7. 风险与回退

- **风险**：`passes/post/` 是 `render/mod.rs` 重出口最多的区域（36 符号），大幅拆分期间若同步猛删过渡导出，容易导致 `driver`/`overlay`/`remote` 编译大面积红。
- **应对**：严格分两步：本段在 `passes/post/mod.rs` 与 `render/mod.rs` 优先保留最小过渡 `pub use` 使 `overlay`/`remote` 零痛编译，待 `13.9`/`13.10` 全面改接新 `port/` 与 `POST_PARAM_RANGES` 后再收口删除过渡出口。
- **回退**：安全修复 / 3 项 D2 Bug 修复 / `post/` 四层拆分 / `OverlayGpu` 整合 / WGSL 清洁分别独立成 commit，均可单独回退。

---

## 8. 参考材料

- [全量源码诊断报告 §3.7](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [12.1 feature 模块架构与控制面导读](../../12-架构解耦与体验性能优化/12.1-feature模块解耦/feature模块架构与控制面导读.md)
