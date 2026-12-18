# 新增渲染 Pass 与 Feature：编写与接入引擎全流程

给一个 Vulkan 渲染器加新效果，最常见的阻碍不是着色器本身，而是周围那一圈接线成本：要在启动链里建资源、在缩窗函数里重建目标、在热重载里替换管线、在帧循环里同步 Bevy 设置并传参、在录制函数里塞进正确阶段、在提交后翻转历史状态、在退出时按反序销毁——以前每加一个效果，往往要同时改七八个中心文件。

读完这篇笔记，你可以根据新功能的定位选对接入层级，照着真实工程接口写出一个新的 `RenderFeature`（功能管家）和 `RenderPass`（单次执行通道），把它接进 `ash_renderer` 的完整生命周期与着色器热重载体系，并通过全部自动架构守卫和验证层检查。

> **全篇核心不变式：新渲染功能默认通过 `RenderFeature`（持有资源、每帧备料）+ `RenderPass`（在指定时机录制 GPU 命令）+ `FrameBlackboard`（跨阶段只读共享数据板）接入统一托管器 `RenderFeatureHost`；引擎主干只认 10 个有序注入点和黑板，不硬编码具体扩展功能的类型。**

---

## 先定层级：可插拔视觉效果、核心常驻光照与直调基础管线走三条不同接入路

写代码之前，必须先判断这个新功能在渲染器里的定位。`ash_renderer` 把全部渲染模块按耦合程度和可拆卸性划成了三层（加上末段调试界面壳），对应源码里的枚举和目录落位如下：

| 层级与代码枚举 | 适合放什么功能 | 源码落点 | 接入方式与约束 |
|---|---|---|---|
| **扩展层**<br/>`FeatureTier::Extension` | 大气透视、体积雾、夜空、云层、雨雪、镜头滤镜等自然氛围或风格化效果 | `ash_renderer/crates/ash_render_extensions/src/<功能名>/` | **100% 走 `RenderFeature` + `RenderPass`**；支持单件开关、总开关一键零开销跳过、随时卸载；显式豁免单文件 700 行上限；**0 改动核心主干文件** |
| **特性层**<br/>`FeatureTier::Feature` | 决定基础写实画质的核心光影与屏幕空间计算（现役共 5 个：`ibl`、`shadow`、`gi`、`ssao`、`reflection`） | `ash_renderer/crates/ash_render_features/src/<功能名>/` | 与扩展层共用同一套 `RenderFeature` + `RenderPass` 接口，但**不可卸载、不可整包关闭**（内部算法开关关闭时必须向黑板交出兜底绑定集）；严控单文件 ≤ 700 行 |
| **基础层**<br/>`RenderPackTier::Base` | 改基础几何布局、主延迟合成、透明前向或零拷贝交换链呈现出口（现役 6 包：`RayTracingGpu`、`VisibilityGpu`、`GBufferGpu`、`LightingGpu`、`TransparentGpu`、`PostGpu`） | `ash_renderer/crates/ash_render_base/src/<功能名>/` + `frame/` | **刻意不套用通道抽象**，由 `CoreRenderPacks` 直接持有并显式调用，避免抽象开销和额外全屏拷贝；严控单文件 ≤ 700 行 |

判断规则很直接：

- **绝大多数新视觉效果（天气、氛围、后处理滤镜、水体等）一律放 `FeatureTier::Extension`**——改动最小、拔插干净、不会触碰核心管线。
- 只有当新功能属于基础写实光照体系、下游主合成必须固定绑定它的输出集时，才考虑 `FeatureTier::Feature`。
- 只有当改动直接涉及 G-buffer 附件格式、交换链零拷贝呈现或与主深度/运动矢量强耦合（例如速度缓冲与 TAA）时，才直接修改 `RenderPackTier::Base`。

---

## 写一个可插拔 Feature 只需 6 个标准件，核心主干改动为零

如果目标是一个可插拔视觉扩展（`FeatureTier::Extension`），只需要在独立子目录下写齐 5 个文件，再在总挂载入口加 3 处一行登记，**不需要修改 `FrameInput`、`draw_frame.rs`、`record_frame.rs`、`resize.rs`、`shader_reloader.rs` 或 `vulkan_lifecycle.rs` 中的任何一行**。

### 目录结构（6 个标准件）

```text
ash_renderer/crates/ash_render_extensions/src/<name>/
  mod.rs          # 1. 模块导出、静态 PIPELINES / SET_LAYOUTS 切片与 register_settings(app)
  settings.rs     # 2. 纯数据 Bevy Resource（Clone + Default，零 Vulkan 依赖，供 UI/BRP 读写）
  feature.rs      # 3. 实现 RenderFeature（持有管线、私有目标、设置副本与 1~N 个 RenderPass）
  passes/         # 4. 1~N 个实现 RenderPass 的子通道（推荐一通道一文件）
ash_renderer/shaders/extensions/<name>/
  *.wgsl          # 5. WGSL 着色器（启动外部直读缓存编译，保存即自动热重载）
ash_renderer/crates/ash_render_extensions/src/lib.rs
                  # 6. 在该文件里追加设置注册、Feature 挂载与静态切片汇总
```

先弄清这里出现的两个核心 trait（接口约定）：

- **`RenderFeature`**（位于 `crates/ash_render_core/src/feature_pass/render_feature.rs`）：长期存活的功能大管家。它持有 Vulkan 管线、私有纹理/缓冲和跨帧历史状态，负责在启动时创建资源、每帧同步 Bevy 设置并做 CPU 备料、决定这一帧往队列里投递哪几个通道、在提交后翻转历史槽，以及响应缩窗和着色器热重载。
- **`RenderPass`**（位于 `crates/ash_render_core/src/feature_pass/render_pass.rs`）：单次 GPU 录制单元。它由所属 `RenderFeature` 长期持有，只声明自己挂在哪个注入点（`event()`）、同点排序权重（`order()`），并在录制阶段通过只读上下文 `PassExecuteCtx` 往命令缓冲写入绘制或计算指令。

### 最小可运行示例（严格对齐现役 trait 签名）

下面是一个完整的可插拔扩展模板（对应 `crates/ash_render_core/src/feature_pass/` 与 `crates/ash_render_extensions/src/extension_template_tests.rs` 的真实签名）：

```rust
// 1. settings.rs —— 纯数据 Bevy Resource，严禁引入 ash::vk
use bevy::prelude::*;

#[derive(Resource, Clone, Copy, Debug)]
pub struct FogSettings {
    pub enabled: bool,
    pub density: f32,
}

impl Default for FogSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            density: 0.02,
        }
    }
}
```

```rust
// 2. passes/fog_apply_pass.rs —— 单次执行通道，每帧由 Feature 刷新轻量绘制句柄
use ash_render_core::feature_pass::{PassExecuteCtx, RenderPass, RenderPassEvent};

#[derive(Default)]
pub struct FogApplyPass {
    // 存放本帧 prepare 准备好的轻句柄与 push 常量（非拥有权，零堆分配）
    density: f32,
    active: bool,
}

impl FogApplyPass {
    pub(crate) fn update(&mut self, active: bool, density: f32) {
        self.active = active;
        self.density = density;
    }
}

impl RenderPass for FogApplyPass {
    fn id(&self) -> &'static str { "fog_apply" }
    fn label(&self) -> &'static str { "体积雾合成" }
    fn event(&self) -> RenderPassEvent { RenderPassEvent::PostOpaqueAtmosphere }
    fn order(&self) -> i32 { 100 }

    fn execute(&self, ctx: &PassExecuteCtx<'_>) {
        if !self.active {
            return;
        }
        // 通过 ctx.device / ctx.cb / ctx.blackboard 读取核心附件、绑定集与相机/太阳参数，
        // 录制全屏绘制或计算派发；若临时改了核心附件布局，离开前必须切回约定布局。
        let _hdr_view = ctx.blackboard.core_targets.hdr_view;
        let _frame_set = ctx.blackboard.core_sets.frame_uniform_set;
    }
}
```

```rust
// 3. feature.rs —— 功能大管家，统一接管全生命周期
use std::any::Any;
use bevy::prelude::World;

use ash_render_core::core::pipeline::pipeline_reloader::PipelineReloader;
use ash_render_core::error::Result;
use ash_render_core::feature_pass::{
    ExtensionBlackboardValue, FeatureCreateCtx, FeaturePrepareCtx, FeaturePrepareOutcome,
    FeatureResizeCtx, FeatureTier, RenderFeature, RenderPass, RenderPassQueue,
};

use super::passes::FogApplyPass;
use super::settings::FogSettings;

pub struct VolumetricFogFeature {
    enabled: bool,
    settings: FogSettings,
    apply_pass: FogApplyPass,
    // 私有管线与 GPU 资源：字段顺序即 Rust Drop 析构顺序（先管线，后描述符/目标/缓冲）
}

impl VolumetricFogFeature {
    pub fn create(create: &mut FeatureCreateCtx<'_>) -> Result<Self> {
        let _ = (create.ctx, create.set_layouts, create.extent);
        Ok(Self {
            enabled: true,
            settings: FogSettings::default(),
            apply_pass: FogApplyPass::default(),
        })
    }
}

impl RenderFeature for VolumetricFogFeature {
    fn id(&self) -> &'static str { "volumetric_fog" }
    fn label(&self) -> &'static str { "大气透视与体积雾" }
    fn tier(&self) -> FeatureTier { FeatureTier::Extension }
    fn as_any(&self) -> &dyn Any { self }
    fn as_any_mut(&mut self) -> &mut dyn Any { self }
    fn is_enabled(&self) -> bool { self.enabled }
    fn set_enabled(&mut self, enabled: bool) { self.enabled = enabled; }

    // 每帧 draw_frame 之前由驱动自动调用：直接从 Bevy World 同步设置，无需改动 FrameInput
    fn extract_settings(&mut self, world: &mut World) {
        if let Some(&s) = world.get_resource::<FogSettings>() {
            self.settings = s;
        }
    }

    // 窗口缩放时由驱动在唯一一次 device_wait_idle 后自动调用
    fn resize_idle(&mut self, rc: &FeatureResizeCtx<'_>) -> Result<()> {
        let _dev = rc.device_ctx()?;
        let _new_extent = rc.extent;
        Ok(())
    }

    // 保存 WGSL 触发热重载时，由驱动在唯一一次 device_wait_idle 后自动调用
    fn reload_pipelines_idle(&mut self, _reloader: &mut PipelineReloader<'_>) -> Result<()> {
        Ok(())
    }

    // 每帧 CPU 备料：写本帧槽 UBO、向黑板发布扩展槽、决定投递 0~N 个通道
    fn prepare(
        &mut self,
        ctx: &mut FeaturePrepareCtx<'_>,
        queue: &mut RenderPassQueue,
    ) -> Result<FeaturePrepareOutcome> {
        if !self.settings.enabled {
            self.apply_pass.update(false, 0.0);
            return Ok(FeaturePrepareOutcome::Disabled("体积雾开关关闭"));
        }
        ctx.blackboard.publish_extension_slot(
            "fog_density",
            ExtensionBlackboardValue::Scalar(self.settings.density),
        );
        self.apply_pass.update(true, self.settings.density);
        queue.enqueue_single(&self.apply_pass); // 等价于 queue.enqueue(0, &self.apply_pass)
        Ok(FeaturePrepareOutcome::Active)
    }

    // 必须与 prepare 中 queue.enqueue(pass_index, ...) 使用的下标一一对应
    fn render_pass(&self, pass_index: usize) -> Option<&dyn RenderPass> {
        (pass_index == 0).then_some(&self.apply_pass)
    }

    // 本帧命令提交到 GPU 队列成功后回调，用于翻转时域历史奇偶槽或推进收敛状态
    fn on_submitted(&mut self, _slot: usize) {}
}
```

### 在 `crates/ash_render_extensions/src/lib.rs` 接入引擎（3 处一行登记）

写完上述模块后，只需打开 `ash_renderer/crates/ash_render_extensions/src/lib.rs` 追加三处接入：

1. **汇总管线与描述符集布局声明**：把模块的 `PIPELINES` / `SET_LAYOUTS` 拼进文件顶部的 `pub const PIPELINES` 与 `SET_LAYOUTS`（它们会被 `src/render/registry/mod.rs` 在编译期自动并入全仓 ABI 校验表 `ALL_PIPELINES` / `ALL_SETS`）。
2. **注册纯数据设置**：在 `register_extension_settings(app)` 中加一行 `volumetric_fog::register_settings(app);`（内含 `app.init_resource::<FogSettings>()`），由 `AshDriverPlugin` 在启动时统一调用。
3. **启动挂载**：在 `mount_extension_features(host, create)` 中加一行：
   ```rust
   host.register(Box::new(volumetric_fog::VolumetricFogFeature::create(create)?))
       .map_err(|e| VulkanError::Init(format!("挂载 volumetric_fog 失败: {e}")))?;
   ```

一旦完成这三行登记，引擎会自动把该功能串进整个运行期闭环：

```mermaid
flowchart TD
    S["Startup：init_vulkan<br/>CoreRenderStages（6 基础 + 2 调试壳）+ FeatureStages（5 特性）<br/>→ mount_extension_features（挂载扩展功能）"]
    L1["每帧 Last ①：reload_shaders<br/>保存 WGSL → 唯一 device_wait_idle → feature_host.reload_all_pipelines_idle"]
    L2["每帧 Last ②：extract_feature_settings<br/>自动调用每个 Feature::extract_settings(&mut World)"]
    L3["每帧 Last ③：draw_frame<br/>缩窗 resize_all_idle → on_frame_begin_all → wait_for_slot → on_slot_ready_all<br/>→ 填 FrameBlackboard → prepare_features → 写主帧 UBO → 基础/Post → prepare_extensions → finalize_queue<br/>→ record_frame 按 10 个 RenderPassEvent 派发 → submit → on_submitted_all → FrameTrace"]
    L4["每帧 Last ④：flush_feature_world_updates<br/>自动调用每个 Feature::flush_world_updates(&mut World)"]
    E["退出 OnAppExitSystems：teardown_vulkan<br/>device_wait_idle → 先移除 RenderFeatureHost（逆序拆扩展 → 逆序拆特性）<br/>→ 移除 SetLayouts → CoreRenderPacks::remove_all → BaseVulkanChain"]

    S --> L1 --> L2 --> L3 --> L4 --> E
```

临时关闭对比基线时，调用 `host.set_enabled("volumetric_fog", false)` 或总开关 `host.set_extensions_enabled(false)` 即可做到**零备料、零 GPU 指令、零屏障**；彻底移除只需注释挂载行或在停机后调用 `host.unregister("volumetric_fog")`。

---

## 选准 RenderPassEvent 与排序规则，并守住每个点位的图像布局契约

搞定功能结构后，最关键的一步是决定把通道插在整帧的哪一刻。`ash_renderer` 在 `crates/ash_render_core/src/feature_pass/render_pass_event.rs` 里按真实 GPU 执行顺序固定了 **10 个 `RenderPassEvent` 注入点**（枚举值 `0..9` 即执行顺序）：

| 序 | `RenderPassEvent` | 所在整帧阶段 | 现役通道 / 适用场景 | 进入与离开必须维持的核心附件布局 |
|---|---|---|---|---|
| 0 | `PreCompute` | ① 进场屏障后、光追与可见性前 | 现役：`IblBakePass`（100）<br/>适用：离屏环境烘焙与独立前置计算 | 交换链/HDR/G-buffer 处于写入布局，主深度为深度附件 |
| 1 | `AfterVisibility` | ② 可见性剔除后、光源分簇前 | 现役：`ShadowCommandPass`（100）<br/>适用：消费视锥/阴影标记的计算 | 基础可见性环已完成 compute 屏障，核心图像布局不变 |
| 2 | `ShadowDepth` | ③ 前置计算后、④ G-buffer 前 | 现役：`ShadowDepthPass`（100）<br/>适用：级联阴影深度、顶部降水遮蔽深度 | 仅读写模块私有深度目标，离开前须将其转为只读 |
| 3 | `AfterGBuffer` | ④ G-buffer 转只读后、⑤ 屏幕前光照前 | 适用：地表湿润积水、朝上积雪等表面修饰 | G-buffer×4 与主深度 `SHADER_READ_ONLY`；HDR `COLOR_ATTACHMENT` |
| 4 | `PreLighting` | ⑤ 屏幕前光照（主合成前） | 现役：`GiMainPass`（100）→ `SsaoPass`（200）→ `ShadowScreenRenderPass`（300） | 同 `AfterGBuffer` |
| 5 | `AfterComposite` | ⑥ 主延迟光照合成写完 HDR 后 | 现役：`ReflectionPass`（100）<br/>适用：依赖主着色结果的屏幕反射 | HDR `COLOR_ATTACHMENT`；G-buffer×4 与主深度 `SHADER_READ_ONLY` |
| 6 | `PostOpaqueAtmosphere` | ⑥ 主着色/SSR 后、⑦ 透明前向前 | 适用：大气透视、Froxel 体积雾、夜空星空、2D/3D 云层 | 同 `AfterComposite` |
| 7 | `PostTransparent` | ⑦ 透明前向后、HDR 转只读前 | 适用：雨雪粒子、闪电、彩虹、太阳光晕 | HDR `COLOR_ATTACHMENT`；主深度已归还 `SHADER_READ_ONLY` |
| 8 | `BeforePostLdr` | ⑧ Hi-Z 归约后、⑨ Tonemap 前 | 适用：读取只读 HDR 与 Hi-Z 的后处理前置计算 | HDR、G-buffer×4 与主深度均为 `SHADER_READ_ONLY` |
| 9 | `AfterPostLdr`（别名 `POST_TONEMAP`） | ⑨ 后处理写完 LDR 后、⑩ SMAA neighborhood 与调试叠层前 | 现役：`GiDebugViewPass`（100）<br/>适用：显示域滤镜、镜头雨滴、暗视觉 | LDR、HDR、G-buffer×4 与主深度 `SHADER_READ_ONLY`；交换链 `COLOR_ATTACHMENT` |

### 同注入点内的执行顺序是完全确定的

每帧所有 `Feature::prepare` 执行完后，`RenderPassQueue::finalize`（`crates/ash_render_core/src/feature_pass/render_pass.rs`）会对本帧入队的全部通道执行原地排序，并生成每个注入点的 `O(1)` 连续切片索引，排序键为五元组：

```text
(event, tier[先 Feature 后 Extension], order, registration_seq, enqueue_seq)
```

这里有两条直接影响开发的推论：

1. **同一注入点内，`FeatureTier::Feature` 永远排在 `FeatureTier::Extension` 前面**。哪怕一个扩展通道把 `order()` 设成 `-100`，挂在 `PreLighting` 时也依然排在 `GiMainPass`（100）、`SsaoPass`（200）、`ShadowScreenRenderPass`（300）之后——确保基础光影先产出，扩展效果绝不会抢在核心光照前运行。
2. **所有通道必须遵守两条录制硬规矩**：
   - 如果通道内部为了用计算着色器读写某张核心附件（例如把 HDR 从 `COLOR_ATTACHMENT_OPTIMAL` 切去 `GENERAL`），离开 `execute` 前必须插屏障把它切回上表规定的布局；
   - 离开 `execute` 时不得留有未闭合的 `cmd_begin_rendering`，自建图像的写入也要挂好同步屏障。

---

## 通过 FrameBlackboard 读核心数据、跨通道传值，且稳态零堆分配

解耦主干之后，新通道不再从 `FrameInput` 或大结构体里到处借用对象，而是统一读写 **`FrameBlackboard`**（标准帧资源板，位于 `crates/ash_render_core/src/feature_pass/frame_blackboard.rs`）。每帧 `feature_stage.rs` 在备料前调用 `feature_host.begin_frame(...)` 刷新黑板，并复用内部 `Vec` 容量，保证稳态零堆分配。

黑板按读写权限拆成三块：

1. **基础层只读快照与句柄（全部通道可读）**：
   - `timing`：`slot`（当前在飞帧槽 `0` 或 `1`）、`extent`、`time_secs`、`dt_secs`；
   - `camera`：`view_proj`、`inv_view_proj`、`position`、`rotation`、`forward`、`near`、`fov`、`aspect_ratio`、`valid`；
   - `sun`：`dir_to_light`、`light_color`、`ambient_color`；
   - `scene`：`render_mode`、`display_mode`、`scene_aabb`、`scene_extents`、`indirect_count`、`scene_clean`、`model_only`、`lod_pending`、`outdoor_factor`；
   - `core_sets`：7 套公共描述符集——`frame_uniform_set`、`bindless_set`、`instance_set`、`gbuffer_sampled_set`、`cluster_set`、`hiz_set`（预热期可能为 `None`）、`ray_scene_set`（无硬件光追或关闭时为 `None`）；
   - `core_targets`：`hdr_image`/`hdr_view`、`ldr_image`/`ldr_view`/`ldr_extent`、`swapchain_image`/`swapchain_view`、`depth_image`/`depth_view`、`hiz_image`/`hiz_levels`、`mesh_vertex_buffer`/`mesh_index_buffer`；
   - 列表视图：`active_lights()`（当前活跃局部光源切片）、`light_dirty_writes_total()`、`dirty_model_slots()`。
2. **核心特性强类型产出（`blackboard.feature`，由 5 个常驻特性与 `PostGpu` 写入，下游只读消费）**：
   - `ibl_set`、`ibl_baked_this_frame`、`ibl_frame_summary`；
   - `shadow_set`、`shadow_mask_set`；
   - `scgi_set`、`gi_frame_summary`、`outdoor_sky_openness`（`0.0` 封闭室内到 `1.0` 开阔室外，天气与昼夜系统可直接读取它控制室内外权重）；
   - `ssao_set`、`exposure_set`、`bloom_set`。
3. **扩展层轻量联动槽（`publish_extension_slot` / `extension_*`）**：
   - 两个扩展功能之间（例如天气中枢向云、雾、雨雪广播风向或湿度）可以通过静态键名发布纯 `Copy` 轻量值：`ExtensionBlackboardValue::{DescSet, ImageView, Scalar, Vec4}`。
   - 发布端在 `prepare` 中调用 `ctx.blackboard.publish_extension_slot("wind_vec", ExtensionBlackboardValue::Vec4(...))`；下游在 `prepare` 或 `execute` 中用 `blackboard.extension_vec4("wind_vec")`、`extension_set(...)`、`extension_image(...)`、`extension_scalar(...)` 读取。同键名原地覆盖，不分配堆内存。

另外两个容易忽略的 ECS 交互钩子也在 `RenderFeature` 上：

- **读 Bevy World**：覆写 `extract_settings(&mut self, world: &mut World)`，在 `draw_frame` 之前执行；
- **向 Bevy World 回写**：如果 GPU 侧自适应算出了需要反馈给 UI 或设置资源的数值（例如 `GiFeature` 根据场景包围盒自动调整的 `auto_volume` 参数），覆写 `flush_world_updates(&mut self, world: &mut World)`，驱动会在 `draw_frame` 结束后自动执行它，不污染帧循环。

---

## 一个 Feature 可以跨多个阶段投递多枚 Pass：对照项目里的真实样例

真实渲染功能常常不是“一个功能一个 Pass”，而是一个功能持有一组共享目标和参数，在同一帧的不同注入点干不同的活。工程里现役的三个特性功能正好覆盖了最常见的三种形态，写新功能时可以直接照着抄结构：

### 形态 A：单通道 + 兜底集——`SsaoFeature`

源码：`ash_renderer/crates/ash_render_features/src/ssao/ssao_feature.rs` 与 `passes/ssao_pass.rs`。

- `SsaoFeature` 持有 `gpu: SsaoGpu`、`settings: SsaoSettings` 和单个 `pass: SsaoPass`；
- `prepare` 里先清掉上一帧的 `self.pass.set_draw(None)`，备料后把结果写入 `ctx.blackboard.feature.ssao_set = Some(ao_set)`（即使 `settings.enabled == false`，`ao_set` 也是 1×1 白图兜底集）；
- 只有本帧真正需要录制时，才调 `queue.enqueue_single(&self.pass)`；否则零指令跳过；
- `on_submitted(slot)` 把 `recorded_this_frame` 交给 `gpu.on_submitted` 标记该槽位新鲜度。

### 形态 B：一功能跨三阶段多通道——`ShadowFeature`

源码：`ash_renderer/crates/ash_render_features/src/shadow/shadow_feature.rs`。

- 单个 `ShadowFeature` 内部同时持有 3 枚独立 `RenderPass`：
  - `pass_index = 0`：`ShadowCommandPass`（挂 `AfterVisibility`，order `100`，组装阴影间接命令）；
  - `pass_index = 1`：`ShadowDepthPass`（挂 `ShadowDepth`，order `100`，光栅化 4 级联深度并处理首帧 `init_mask` 布局初始化）；
  - `pass_index = 2`：`ShadowScreenRenderPass`（挂 `PreLighting`，order `300`，求值全屏 `ShadowMask` 与双边去噪）。
- `prepare` 按当帧情况分别决定每枚通道要不要入队：例如静态场景级联缓存命中（`dirty_mask == 0`）时，只入队 `pass_index = 2` 做屏幕求值，彻底跳过 `0` 和 `1`；一旦关影则三枚都不入队，但仍向黑板发布 `shadow_set` 和恒亮 `dummy_set`。
- `render_pass(pass_index)` 用 `match pass_index` 严格映射 `0 / 1 / 2` 返回对应引用。

### 形态 C：带帧初失效、异步读回与帧末回写——`GiFeature`

源码：`ash_renderer/crates/ash_render_features/src/gi/gi_feature.rs`。

- 跨 2 个注入点：`GiMainPass`（`PreLighting` 100）和 `GiDebugViewPass`（`AfterPostLdr` 100，仅调试视图开启时入队）；
- 覆写了全套进阶钩子：
  - `on_frame_begin()`：每帧最早触发，清除未提交帧的跨帧延续资格；
  - `on_slot_ready(slot)`：等完当前帧槽 `fence`（GPU 已用完该槽的凭证）后，安全收割两帧前写回的 160 B 统计回读，不再碰 GPU 正在写的槽；
  - `wants_rt_mask_alpha_test()`：向基础光追底座声明本帧是否需要为 `MASK` 镂空材质开启 alpha test；
  - `flush_world_updates(world)`：帧末把室内包围盒自适应算出的体素参数回写进 `GiSettings`。

---

## 新增 WGSL 着色器与描述符集布局时，加载编译、ABI 校验与热重载怎么接通

带自定义着色器的新通道，需要同时打通“启动外部加载、运行期 ABI 对账、保存文件热重载”三件事。在 `ash_renderer` 里这三条线共用 `../ash_shader_compiler/`，按下面四步就能一次接通：

1. **放对 WGSL 路径**：
   - 新入口着色器放进 `ash_renderer/shaders/extensions/<name>/<shader_stem>.wgsl`（不要放进 `shaders/common/`，那个目录专放被 `// #import <name>` 引用的公共片段）。
   - 启动时 `ShaderLibrary` 会自动递归扫描 `shaders/` 下所有入口 `.wgsl`，按内容 SHA-256 命中 `.ashspv` 磁盘缓存或并行调用 `naga` + `spirv-val` 编译，并输出 `RuntimeShader` 反射表。
2. **声明跨端结构体布局守卫（如新增 UBO/SSBO 结构体）**：
   - 在 Rust 定义处用 `std::mem::offset_of!` 和 `size_of` 做编译期断言；
   - 在 `ash_shader_compiler/src/host_layout.rs` 的 `HOST_LAYOUT_GATE` 表里追加该结构体名、总字节跨度和关键字段偏移，保证启动加载和运行期热重载每次改 WGSL 都逐字节验明正身。
3. **声明 `SetLayoutDesc` 与 `PipelineDesc` 并挂进自声明切片**：
   - 用 `PipelineDesc::compute(...)` 或 `PipelineDesc::fullscreen(...)` 声明管线配方（显式列出按 set 0, 1, 2... 顺序绑定的 `SetLayoutDesc` 和 push 常量字节数）；
   - 把模块内所有配方导出为 `pub(crate) const PIPELINES` 与 `SET_LAYOUTS`，再拼进 `crates/ash_render_extensions/src/lib.rs` 的同名切片；
   - 这样 `src/render/registry/tests.rs` 会在无显卡单测里自动检查“零遗漏入口、零重名、零绑定错位”，运行期保存 `.wgsl` 后 `shader_watcher` 也会自动反查依赖并把该管线交给 `reload_pipelines_idle`。
4. **复用共享布局 vs 新增私有描述符集布局（现状约束）**：
   - 如果新扩展通道只需要复用现有共享集（如 `FRAME_SET_DESC`、`GBUFFER_SAMPLED_SET_DESC`、`SHADOW_SET_DESC`、`IBL_SET_DESC`、`HIZ_OCCLUSION_SET_DESC`、`CLUSTER_SET_DESC`、`BINDLESS_SET_DESC`）配合 push 常量，直接把 `FeatureCreateCtx.set_layouts` 传给 `FullscreenPipeline::new` / `ComputeHandles::new`，开箱即用，热重载里调用 `reloader.reload_fullscreen(...)` 或 `reloader.reload_compute(...)` 即可。
   - **现状约束（需要注意）**：目前 `vulkan_lifecycle.rs` 在 `CoreRenderStages::build_set_layouts` 建完全局 `SetLayouts` 后，向 `mount_extension_features` 传入的是只读 `&SetLayouts`（`SetLayouts` 尚无运行期 `register` 方法）。因此，当首个 `FeatureTier::Extension` 模块需要引入**自己的私有 `SetLayoutDesc`**（例如 3D 体积雾的 froxel 纹理与私有参数 UBO）并走全局 `PipelineReloader` 热重载时，需顺手给 `SetLayouts` 补一个 `register(SetLayout)` 方法并把 `FeatureCreateCtx.set_layouts` 改为 `&mut SetLayouts`，或者让该模块内部单独持有一份包含所需共享集+私有集的局部布局表。

---

## 核心常驻特性与直调基础通道的额外接入要求

如果新功能不是扩展层，而是核心常驻特性或直调基础主干，除了上述通用机制外，还有几条硬性附加约束（均由 `src/architecture_tests.rs` 自动拦截）：

### 新增 `FeatureTier::Feature` 核心特性的 4 条附加约束

1. **不可拆卸与不可整包关闭**：`tier()` 返回 `FeatureTier::Feature`，`RenderFeatureHost` 在接口层硬拒对其调用 `unregister` 或 `set_enabled(..., false)`；关闭效果只能通过内部 `*Settings.enabled` 控制。
2. **关档必须交付兜底绑定集**：无论内部开关是否开启或场景是否为空，`prepare` 都必须向 `FrameBlackboard::feature` 写入合法的只读 `DescSet`（例如 `SsaoFeature` 的 1×1 白图集、`ShadowFeature` 的恒亮 `dummy_set`），保证基础主合成管线的 set 绑定永远不悬空。
3. **接入启动装配与 24 点单调 GPU 计时**：
   - 在 `FeatureStages`（`crates/ash_render_features/src/feature_packs.rs`）阶段 A 收集它的 `SetLayout`，阶段 B 按帧内数据依赖序注册进 `feature_host`（现役固定顺序：`Ibl → Shadow → Gi → Ssao → Reflection`）；
   - 如参与核心段计时，覆写 `write_segment_trace(&self, trace: &mut FrameTrace)`，并在 `RenderPass::execute` 中先调 `ctx.ensure_timestamp_reached(前置点)` 再调 `ctx.mark_timestamp(本段点)`（参考 `SsaoPass::execute`），避免前置通道跳过导致 GPU 计时器整槽 `NOT_READY` 或耗时错归到前一段。
4. **体量与边界红线**：基础与特性生产文件单文件硬控 ≤ 700 行（零豁免），且禁止在 `ash_render_base/src/frame/`、`driver/render_loop/`、`driver/view/`、`ash_overlay/src/tool_window/params.rs` 或 6 大基础通道目录中硬编码引用具体特性类型（外部只读查状态统一走包内 `pub mod port;` 经 `RenderFeatureHost::feature::<T>()` 向下转型查询）。

### 改动 `RenderPackTier::Base` 直调基础层的边界

只有涉及 G-buffer 附件格式、基础几何绘制、延迟主合成、透明前向或零拷贝 `PostGpu` 呈现出口（含未来速度缓冲与 TAA）时才直接动基础层：实现 `RenderPackLifecycle`，登记在 `CORE_PACK_MANIFEST` 中，并在 `feature_stage.rs`、`record_frame.rs` 与 `frame_targets.rs` 显式编排，不套入 `RenderFeatureHost`。

---

## 上线前必须避开的五类常见坑与验收清单

实际写新 Pass / Feature 时，下面五类问题最容易在运行期或验证层踩坑：

1. **结构体字段顺序决定销毁顺序**：Rust 按结构体字段声明从上到下依次 `Drop`。持有 Vulkan 对象时，务必把 `Pipeline` 声明在前面，把 `DescriptorPool` / `ImageView` / `Image` / `Buffer` 声明在后面，且永远不要在 `RenderFeature` 里克隆长寿 `Context` 绕开 `teardown_vulkan` 的统一拆除链。
2. **每帧 CPU 写入的 UBO 必须按帧槽双缓冲**：引擎允许 CPU 领先 GPU 最多 2 帧（`MAX_FRAMES_IN_FLIGHT = 2`）。如果新功能每帧往显存写参数 UBO，必须用双帧槽环（`FrameRings`）并按 `ctx.slot()` 读写，绝不能覆写另一帧槽 GPU 正在读的同一块缓冲。
3. **多通道 `pass_index` 与 `render_pass()` 必须 1:1 对齐**：`queue.enqueue(pass_index, &self.my_pass)` 存的只是轻量整数索引；录制时托管器拿这个整数去调 `feature.render_pass(pass_index)`。如果下标写错导致返回 `None`，该通道会被静默跳过。
4. **离开 `execute` 前还原核心附件布局与闭合动态渲染**：哪怕只在某分支下提前 `return`，也要确认没有遗留未闭合的 `cmd_begin_rendering`，且 HDR / LDR / G-buffer / 深度均已切回所在 `RenderPassEvent::layout_contract()` 规定的布局。
5. **核心层不得反向引用 `ash_render_extensions`**：哪怕只为了图省事在基础或特性里引用了一下某个扩展功能的设置结构，也会立刻触发 Cargo 编译期隔离与 `architecture_tests` 报错；共享信号一律改走 `FrameBlackboard`。

### 接入完成后的四步验收

每次新增完一个 Pass 或 Feature，按顺序跑通以下四项即算安全合入：

1. **架构与布局契约单测**：
   ```powershell
   cargo test -p ash_render_extensions --lib
   cargo test -p ash_renderer --lib architecture_tests
   cargo test -p ash_renderer --lib render::registry
   ```
2. **零告警静态检查**：
   ```powershell
   cargo clippy -p ash_render_extensions -p ash_renderer --all-targets -- -D warnings
   ```
3. **验证层与同步验证实机运行**：编译并运行 Debug 版 `ash_renderer`（`Context::new` 会自动开启 Vulkan 核心验证层与 `SYNCHRONIZATION_VALIDATION` 同步验证），依次验证：默认启动、开关切换（确认扩展总开关/单件关闭后零指令归零）、窗口缩放重建、触发一次着色器热重载与优雅退出，日志须保持 **0 VUID / 0 SYNC-HAZARD / 0 警告、退出码 0**。
4. **画面与性能回归核对**：通过 BRP `ash_renderer/frame_dump` 截取开关前后 LDR 图肉眼核对画质无黑块/错位/漏光，再对照 `ash_renderer/perf_stats` 与 `monitor_stats` 确认耗时和显存符合预期。

---

## 参考源码与延伸阅读

- **范式核心源码**：
  - `ash_renderer/crates/ash_render_core/src/feature_pass/render_feature.rs`（`RenderFeature`、`FeatureCreateCtx`、`FeaturePrepareCtx`、`FeatureResizeCtx`）
  - `ash_renderer/crates/ash_render_core/src/feature_pass/render_pass.rs`（`RenderPass`、`PassExecuteCtx`、`RenderPassQueue`）
  - `ash_renderer/crates/ash_render_core/src/feature_pass/render_pass_event.rs`（10 个 `RenderPassEvent` 与布局契约）
  - `ash_renderer/crates/ash_render_core/src/feature_pass/frame_blackboard.rs`（`FrameBlackboard` 全字段与扩展槽 API）
  - `ash_renderer/crates/ash_render_core/src/feature_pass/render_feature_host.rs`（托管器、特性保护与先扩展后特性反序 `Drop`）
- **工程内直接可照抄的真实样例**：
  - 可插拔 6 件套多通道测试样板：`ash_renderer/crates/ash_render_extensions/src/extension_template_tests.rs` 与挂载入口 `ash_renderer/crates/ash_render_extensions/src/lib.rs`
  - 单通道特性样例：`ash_renderer/crates/ash_render_features/src/ssao/ssao_feature.rs`、`passes/ssao_pass.rs`
  - 三通道特性样例：`ash_renderer/crates/ash_render_features/src/shadow/shadow_feature.rs`
  - 带读回与帧末回写特性样例：`ash_renderer/crates/ash_render_features/src/gi/gi_feature.rs`
- **延伸笔记与导读**：
  - 想看一帧 11 段完整录制顺序与 G-buffer/HDR/LDR 流转：[延迟渲染管线一帧全景](延迟渲染管线一帧全景.md)
  - 想了解 `PipelineDesc` 与动态渲染附件对账细节：[动态渲染管线声明](动态渲染管线声明.md)
  - 想了解 `build.rs`、`// #import` 与 `HOST_LAYOUT_GATE` 原理：[naga 与 WGSL 工具链](naga与WGSL工具链.md)
  - 想了解图像布局切换与屏障怎么写才不触发同步报错：[同步模型](../同步与队列/同步模型.md) ｜ [Buffer 形态总表](../资源更新与流送/Buffer形态总表.md)
  - 快速查阅三层边界与阅读路线速查版：[新增渲染功能接入指南（阅读路线）](../../阅读路线/接入指南.md)
