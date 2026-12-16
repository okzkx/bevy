# 方向光级联阴影（Shadow v2）功能流程导读

这篇导读介绍步骤 12.4 重构后的方向光级联阴影系统（**Shadow v2**），面向需要理解或维护 `ash_renderer` 阴影模块的开发者：从 CPU 帧首备料开始，顺着 GPU 独立剔除、5 层深度数组光栅化、独立全屏阴影遮罩与可选去噪，一直走到延迟合成和透明物体接影，以及 BRP / egui 的统一控制面。

**核心判断：Shadow v2 把方向光阴影改造成了一条独立、按需更新且充分利用硬件加速的五步管线——CPU 用稳定包围盒和双级缓存调度只把变脏的级联标出来；GPU 独立完成剔除并只重绘脏层；随后在独立全屏阶段一次性算出 `R8_UNORM` 阴影遮罩（支持无缝切换硬件光追阴影与双边去噪），让主合成阶段只需一次贴图直读就能拿到稳定柔和的阴影。**

## 一、整条阴影链路的一帧总览

下面这张流程图概括了 Shadow v2 在一帧里经历的五个阶段（对应主循环的准备阶段、② 计算前置、③ 阴影深度、④.65 独立全屏阴影遮罩、⑤ 合成与透明消费）：

```mermaid
flowchart TD
    S1["1. CPU 帧首备料<br/>prepare/shadow.rs<br/>缓存场景包围盒 → 算四级联稳定矩阵<br/>→ 双级调度标脏 → 写 800B UBO"] --> S2["2. GPU ② 独立剔除与命令压缩<br/>shadow_build.wgsl<br/>仅 dirty_mask != 0 且非光追后端时录制<br/>单趟遍历实例 → 压缩写入不透明与 MASK 命令环"]
    S2 --> S3["3. GPU ③ 5 层深度数组光栅化<br/>depth_pass.rs<br/>仅重绘脏层，干净层零屏障零写入<br/>不透明纯顶点无片元管线 + MASK 自动 mip 裁切"]
    S3 --> S4["4. GPU ④.65 独立全屏阴影遮罩<br/>screen_shadow.rs（SSAO 之后、合成之前）<br/>CSM 硬件 PCSS + 接触阴影（或 RT 后端直写）<br/>→ 可选 3×3 双边去噪 → 输出 R8_UNORM 遮罩"]
    S4 --> S5["5. GPU ⑤ 延迟合成与透明物体消费<br/>gbuffer_composite.wgsl 单次 textureLoad 读取<br/>transparent_forward.wgsl 4-tap 硬件比较接影"]
```

下面按这五个阶段，用大白话把每一环为什么要这样设计拆开讲透。

### 阶段 1：CPU 帧首备料（`driver/render_loop/prepare/shadow.rs`）

1. **场景包围盒缓存（`SceneAabbCache`）**：只要场景物体没有增删移动，直接复用上一帧算好的整个场景包围盒，不必每帧遍历全部物体。
2. **按档位热切贴图（`ShadowGpu::ensure_targets`）**：运行期在面板或 BRP 切换 Low / Medium / High / Ultra 画质档位时，自动按需重建 5 层阴影深度数组；窗口改变尺寸时同步重建全屏 `R8_UNORM` 阴影遮罩贴图。
3. **防抖动的四级联拟合（`cascade_matrices`）**：按固定的阴影最大距离 `shadow_distance` 解析求出每级视锥的最小外接球，再把阴影相机中心对齐到世界原点网格的整数纹素步长（`texel snapping`，防止相机一移动阴影边缘就锯齿抖动），同时配合硬件深度钳位（`depthClamp`，把超出阴影视锥近裁面的高大物体压到近平面上继续投影而不被裁掉）收紧深度范围，最大化深度精度。
4. **双级缓存调度（`ShadowCacheState::schedule`）**：
   - 画面完全静止时，四级全部不脏（`dirty_mask = 0`），直接跳过后面的 GPU 剔除和深度绘制。
   - 相机移动时，最近的 `c0` 级联每帧更新；较远的 `c1..c3` 只要还在预先外扩的安全半径内，每帧最多轮转刷新 1 个超期级联，避免四级同时重绘造成帧时间尖峰。
   - 只要太阳转动、场景物体变动或手动强制刷新，立刻全部标脏重画，杜绝阴影拖尾残影。
5. **近级联双缓冲翻转（`advance_c0_layer`）与打包 UBO**：5 层深度数组里，第 0 和第 1 层专门留给近级联 `c0` 做交替双缓冲（ping-pong），只有 `c0` 本帧真的要重绘时才在 `0 ↔ 1` 之间翻转，静态帧不翻，确保始终读到有效层。最后把四级矩阵、六裁剪平面、`splits`、`texel`、`inv_span`、PCSS、接触阴影和调试开关打包进 `800 B` 的阴影 UBO。

### 阶段 2：GPU ② 独立剔除与命令组装（`shaders/scene/shadow/shadow_build.wgsl`）

只有在 `dirty_mask != 0` 且当前没有启用硬件光追阴影后端时，才会录制这一段。它彻底解耦了主视图的 `cull.wgsl`，自己单趟遍历全部在场物体实例：

- 只处理本帧标脏的级联，干净级联直接跳过。
- 先做 6 平面视锥剔除；对远处级联还会做分级亚纹素剔除（如果一个小物体在远阴影图里投影还不到一个纹素的零头，直接省掉不画），并按光源视角大小挑选光空间 LOD 简化模型。
- 通过原子计数把可见物体紧密压缩进 4 级不透明命令环和 3 级 MASK（镂空材质，如树叶）命令环，同时把实际条数写进 `32 B` 的 `counts` 缓冲与可见标记。

### 阶段 3：GPU ③ 5 层深度数组光栅化（`render/passes/shadow/passes/depth_pass.rs`）

只向本帧标脏的图层写入深度，干净层不发一条屏障、不画一个三角形：

- **按图层精细同步**：近级联 `c0` 写的是对端空闲的双缓冲层，不会被正在合成的另一层读取，因此只需极轻的 `TOP_OF_PIPE` 屏障，彻底消除跨帧读写停顿；远三级联 `c1..c3` 存放在持久层 `2..4`，只对其中标脏的层加 `FRAGMENT_SHADER` 写后于读（WAR）屏障，确保上一帧读完再覆写。
- **不透明物体走纯顶点无片元管线**：管线入口只有顶点着色器（`entries = &[vs_main]`），彻底省掉片元着色器开销；配合硬件背面剔除（可选关闭兜底）、硬件 reverse-Z `depthBias` 和 `depthClamp` 高速光栅化。
- **MASK 镂空材质覆盖近三级联**：`c0..c2` 按画质档位启用 MASK 投影，`shadow_write_mask.wgsl` 在一致控制流里用 `textureSampleBias(..., -0.5)` 借硬件自动导数做 mip 裁切，解决远处树叶镂空发糊或全漏光的问题。

### 阶段 4：GPU ④.65 独立全屏阴影遮罩（`render/passes/shadow/passes/screen_shadow.rs`）

这一步排在 SSAO 之后、`gbuffer_composite` 之前，把昂贵的阴影滤波从主合成着色器里剥离出来，统一输出一张全屏 `R8_UNORM` 阴影遮罩（0 表示全暗，1 表示全亮）：

- **CSM 主路（`screen_shadow.wgsl`）**：天空像素和背对太阳的表面直接早退；其余像素利用硬件深度比较采样器（`sampler_comparison`，一次硬件采样完成深度对比和 2×2 过滤），结合物理太阳角半径执行 PCSS v2 软阴影（带双端早退：初步探测发现全亮或全暗时跳过后续高成本采样）、RPDB（接收平面深度偏移，按表面斜率精准消除斜坡阴影条纹）、IGN 交错梯度蓝噪声抖动与双级联平滑过渡、末级联最后 12% 距离平滑淡出，以及短步进屏幕空间接触阴影（补齐物体脚底和细缝里的贴地暗影，消除“漂浮感”）。
- **可选硬件光追阴影后端（`screen_shadow_rt.wgsl`）**：复用现有光追加速结构 TLAS 和支持透明镂空测试的 `trace_occluded_masked`，直接把精确阴影结果写进同一张 `R8_UNORM` 原始遮罩，前面的 ② 和 ③ 整段跳过。
- **可选双边去噪（`shadow_denoise.wgsl`，High / Ultra 档）**：用 3×3 窗口按深度和法线相似度做保边滤波，把原始遮罩 `raw` 抚平输出到 `final`，消噪点又不糊过物体轮廓。

### 阶段 5：GPU ⑤ 延迟合成与透明前向消费

- **主延迟合成（`gbuffer_composite.wgsl`，`set 7` 恒定绑定）**：只需要一次极轻的 `textureLoad(shadow_mask)` 就能拿到最终阴影系数乘到方向光上；关闭阴影时 `set 7` 恒绑一张 1×1 纯白 `dummy` 贴图，恒返回 `1.0`。另外内置三种可视化调试视图（`Cascades` 级联分布、`Mask` 遮罩灰度、`MapSlice` 深度切片），打开时自动锁定中性曝光 `1.0` 方便排错。
- **透明物体前向绘制（`transparent_forward.wgsl`，`set 5` 恒定绑定）**：玻璃、半透明水体等不在 GBuffer 里的物体，通过 `shadow_visibility_fast` 做 4-tap 硬件比较采样直接查询深度数组，也能正确接收方向光阴影。

## 二、四层模块结构与改码入口

`ash_renderer/src/render/passes/shadow/` 全部按 **`config` → `resources` → `passes` → `port`** 四层拆分，每个源码文件都控制在 500 行以内：

| 层次 | 现行文件路径 | 核心职责 |
| --- | --- | --- |
| 自治总成 | `passes/shadow/shadow_gpu.rs` | `ShadowStage` / `ShadowGpu` 两阶段建拆、`ensure_targets` 热切画质分辨率、egui 读取的 `ShadowUiSnapshot` |
| `config/` | `settings.rs`、`quality.rs`、`cascades.rs` | `ShadowSettings` 与 `SHADOW_PARAM_RANGES` 唯一范围真源、Low/Medium/High/Ultra 四档画像、稳定解析四级联矩阵计算 |
| `resources/` | `uniforms.rs`、`buffers.rs`、`depth_array.rs`、`mask_targets.rs`、`targets.rs` | 800 B UBO 打包与解码、`DEVICE_LOCAL` 标记与紧凑命令环、5 层 `D16_UNORM` 深度数组与硬件比较采样器、全屏 `R8_UNORM` 遮罩与 1×1 白 `dummy`、描述符集布局定义（`SHADOW_SET_DESC` / `SHADOW_MASK_SET_DESC`） |
| `passes/` | `cull_build.rs`、`depth_pass.rs`、`screen_shadow.rs`、`scheduler.rs` | 独立单趟剔除组装、无 FS 与 MASK 深度光栅化、ScreenShadow / RT / Denoise 全屏阶段、双级缓存调度与按层精细屏障录制束 |
| `port/` | `commands.rs`、`stats.rs` | BRP 与 egui 共享的原子校验写口、按需一次性中转缓冲回读统计（零硬编码字节偏移） |

## 三、各种运行状态的实测表现与硬件回退

- **全静态稳态**：相机位姿、太阳方向、场景脏集、投影矩阵和阴影配置指纹均未变化时，`dirty_mask = 0`，② 和 ③ 整段零命令、零屏障，阴影深度耗时降到 **`gpu_shadow_ms ≈ 0.002 ms`**；每帧只运行 ④.65 的 `ScreenShadow`（Medium 档实测约 **`0.35 ms`**），读取 `active_c0_layer` 与持久层 `2..4`。
- **相机移动稳态**：`c0` 每帧写入对端空闲双缓冲层（`TOP_OF_PIPE` 零跨帧停顿）；`c1..c3` 只要没有越过外扩安全半径 `safe_radius`，每帧最多只轮转重绘 1 个超期的远级联，帧时间平稳无尖峰。
- **太阳转动、物体移动或强制刷新**：`ShadowCacheState` 立刻判定全量失效（`full_invalidate`），当帧 `dirty_mask = 0b1111` 四级齐刷，彻底消除滞后残影。
- **关闭阴影（`enabled = false`）**：②、③、④.65 全部跳过，阴影总耗时降到 **`gpu_shadow_total_ms ≈ 0.003 ms`**；合成阶段 `set 7` 恒绑 1×1 纯白 `dummy`，`transparent_forward` 提前返回 `1.0`，画面与无阴影基线逐字节一致。
- **硬件能力自动回退**：
  - 显卡不支持 `D16_UNORM` 线性深度比较 → 自动回退为 `D32_SFLOAT`；
  - 不支持硬件 `depthClamp` → 把光空间深度盒向太阳一侧拉长，保住镜头外的高大投射体；
  - 不支持 `drawIndirectCount` → 自动回退全量 `cmd_draw_indexed_indirect`；
  - 不支持硬件光追或 TLAS 未就绪 → 选了 `backend = RayTraced` 时自动安全回退到 CSM 主路。

## 四、12.4 代码改动汇总

根据分支统计（`main@7e925cf02..HEAD`），步骤 12.4 共改动 **63 个源码与着色器文件（+5,501 / −2,057 行）**，并新增自动化回归脚本 `tools/shadow_test.py`：

- **着色器体系升级**：
  - **新增 3 个着色器**：`shaders/scene/shadow/screen_shadow.wgsl`、`shaders/scene/shadow/screen_shadow_rt.wgsl`、`shaders/scene/shadow/shadow_denoise.wgsl`。
  - **全面重写 5 个着色器**：`shaders/common/shadow.wgsl`（顺手清零 90 行遗留 GI 死代码）、`shaders/common/shadow_ubo.wgsl`、`shaders/scene/shadow/shadow_build.wgsl`、`shaders/scene/shadow/shadow_write.wgsl`、`shaders/scene/shadow/shadow_write_mask.wgsl`。
  - **接线与解耦 3 个着色器**：`shaders/scene/gbuffer/gbuffer_composite.wgsl`、`shaders/scene/transparent/transparent_forward.wgsl`、解除耦合的 `shaders/gpu_driven/cull.wgsl`。
- **Rust 阴影模块四层重构**：
  - 删除原先平铺的 5 个旧文件（含 652 行的 `shadow_map.rs`、513 行的 `shadow_cascades.rs` 等），拆建 `config/`（4 文件）、`resources/`（5 文件）、`passes/`（5 文件）、`port/`（3 文件）及自治总成 `shadow_gpu.rs`。
  - 配套扩展 `GpuTimer`（每帧 24 个查询点、覆盖 6 段阴影子计时）、`Context` 硬件能力探测（`depthClamp` / `depthBiasClamp` / `D16`）、`SceneAabbCache`，以及 `overlay/tool_window/shadow.rs` 与 `remote/features/shadow.rs`。
