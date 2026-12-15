# 方向光级联阴影（Shadow v2）功能流程导读

> 读者对象：接手 `ash_renderer` 方向光阴影模块的开发者与后续步骤 13 维护者。
> 覆盖范围：从帧循环备料（`prepare/shadow.rs`）→ GPU 独立剔除组装（②）→ 5 层深度数组光栅化（③）→ 独立全屏 `ScreenShadow` / 可选 RT 后端与双边去噪（④.65）→ 延迟合成与透明前向消费（⑤），以及控制面（BRP / egui）。

## 1. 一眼看懂全链路数据流

```text
[CPU 帧备料 prepare/shadow.rs]
  ├─ SceneAabbCache（静态帧零遍历缓存场景 AABB）
  ├─ ShadowGpu::ensure_targets（按档位热切 5 层深度数组 / 按窗口 resize R8 ShadowMask）
  ├─ cascade_matrices（固定 shadow_distance + 解析视锥最小外接球 + 世界原点 texel snapping + depthClamp 紧深度盒）
  ├─ ShadowCacheState::schedule（全静态跳过 dirty=0 / 动相机 c0 每帧 + c1..c3 裕量越界或每帧至多轮转 1 级 / 太阳与场景脏全刷）
  ├─ advance_c0_layer（仅 c0 重绘时 ping-pong 翻转层 0↔1，彻底消除跨帧 WAR 停顿且静态帧读有效层）
  └─ pack_shadow_uniforms（800 B UBO：矩阵/六平面/splits/texel/inv_span/pcss/contact/debug/screen）
        │
        ▼
[GPU ② Compute 前置：shadow_build.wgsl]（仅 dirty_mask != 0 且非 RT 后端时录）
  └─ 单趟遍历在场实例 → 仅处理脏级联 → 6 平面剔除 + 远级联分级亚 texel 剔除 + 光空间 LOD
     → 原子压缩写入 4 级不透明命令环 + 3 级 MASK 命令环 + 32 B counts（与 c0..c3 标记）
        │
        ▼
[GPU ③ 阴影深度光栅化：depth_pass.rs]（仅写脏层；干净层零屏障零写入）
  ├─ 层级精细屏障：c0 双缓冲层 TOP_OF_PIPE（零跨帧停顿）；持久层 c1..c3 仅脏层做 FRAGMENT_SHADER WAR
  ├─ 不透明：真正无 FS 管线（`entries = &[vs_main]`）+ 硬件 BACK 剔除（可选 NONE 兜底）+ 硬件 reverse-Z depthBias + depthClamp
  └─ MASK（c0..c2 按档位）：`shadow_write_mask.wgsl` 一致控制流 `textureSampleBias(..., -0.5)` 自动导数 mip 裁切
        │
        ▼
[GPU ④.65 独立全屏遮罩：screen_shadow.rs]（SSAO 之后、gbuffer_composite 之前）
  ├─ CSM 主路（screen_shadow.wgsl）：天空/背光早退 → 硬件 `sampler_comparison` + 物理角半径 PCSS v2（双端早退）+ RPDB
  │    + IGN 蓝噪声抖动/双级过渡 + 末级 12% 远距淡出 + 短步进屏幕空间接触阴影 → 输出 `R8_UNORM` raw
  ├─ 可选 RT 后端（screen_shadow_rt.wgsl，D7）：复用 TLAS + `trace_occluded_masked` 直写同一 `R8_UNORM` raw（跳过 ②③）
  └─ 可选双边去噪（shadow_denoise.wgsl，High/Ultra）：3×3 深度 + 法线引导边缘保持滤波 raw → final
        │
        ▼
[GPU ⑤ 消费端]
  ├─ gbuffer_composite.wgsl（set7 恒绑）：单次 `textureLoad(shadow_mask)` 乘方向光（关档绑 1×1 白 dummy 恒 1.0）
  │    + 三种可视化调试视图（Cascades / Mask / MapSlice，自动锁中性曝光 1.0）
  └─ transparent_forward.wgsl（set5 恒绑）：`shadow_visibility_fast` 4-tap 硬件比较采样为玻璃/透明体接影
```

## 2. 模块四层职责分工表

`ash_renderer/src/render/passes/shadow/` 全量按四层拆分（单文件均 `< 500` 行）：

| 层 | 文件 | 核心职责 |
|---|---|---|
| 自治总成 | `shadow_gpu.rs` | `ShadowStage` / `ShadowGpu` 两阶段建拆、`ensure_targets` 热切分辨率、`ShadowUiSnapshot` |
| `config/` | `settings.rs` / `quality.rs` / `cascades.rs` | `ShadowSettings` + `SHADOW_PARAM_RANGES` 唯一真源、Low/Medium/High/Ultra 画像、稳定解析四级联拟合 |
| `resources/` | `uniforms.rs` / `buffers.rs` / `depth_array.rs` / `mask_targets.rs` / `targets.rs` | 800 B UBO 打包/解码、`DEVICE_LOCAL` 标记与紧凑命令环、5 层 `D16_UNORM` 深度数组与 `sampler_comparison`、全屏 `R8_UNORM` 遮罩与 1×1 白 dummy、`SHADOW_SET_DESC` / `SHADOW_MASK_SET_DESC` |
| `passes/` | `cull_build.rs` / `depth_pass.rs` / `screen_shadow.rs` / `scheduler.rs` | 独立单趟剔除组装、真正无 FS + MASK 光栅化、ScreenShadow / RT / Denoise 全屏 pass、两级缓存调度与层级精细屏障录制束 |
| `port/` | `commands.rs` / `stats.rs` | BRP 与 egui 共享的原子校验写口、按需一次性 staging 回读统计（零硬编码偏移） |

## 3. 稳态、跳过、热切换与回退路径

- **全静态稳态**：相机位姿、太阳方向、场景脏集、投影与配置指纹均不变 → `dirty_mask = 0`，②③ 整段零命令零屏障（`gpu_shadow_ms ≈ 0.002 ms`），仅跑 ④.65 `ScreenShadow`（Medium `0.35 ms`），读取 `active_c0_layer` 与持久层 `2..4`。
- **动态移动稳态**：`c0` 每帧写对端 ping-pong 层（`TOP_OF_PIPE` 零跨帧停顿）；`c1..c3` 只要未越过外扩安全半径 `safe_radius`，每帧至多轮转刷新 1 个超期远级联，避免多级联同帧尖峰。
- **太阳转动 / 动态物体 / `force_update`**：`ShadowCacheState` 立即判定 `full_invalidate`，当帧 `dirty_mask = 0b1111` 全刷新，杜绝滞后残影。
- **关档（`enabled = false`）**：②③④.65 全部跳过（`gpu_shadow_total_ms ≈ 0.003 ms`），合成 set7 恒绑 1×1 白 `dummy`，`transparent_forward` 早退返 `1.0`，画面逐字节回退无阴影基线。
- **硬件能力回退**：不支持 `D16_UNORM` 线性比较时自动回退 `D32_SFLOAT`；不支持 `depthClamp` 时光盒向太阳侧拉长保投射体；不支持 `drawIndirectCount` 时回退全量 `cmd_draw_indexed_indirect`；不支持 RT 或 TLAS 未就绪时 `backend = RayTraced` 自动回退 CSM。

## 4. 代码改动摘要（`main@7e925cf02..HEAD`）

- 共改动 **63 个源码/着色器文件（+5,501 / -2,057 行）**，外加新增回归测试脚本 `tools/shadow_test.py`：
  - **新增着色器**：`screen_shadow.wgsl`、`screen_shadow_rt.wgsl`、`shadow_denoise.wgsl`；全面重写 `common/shadow.wgsl`（清零 90 行 GI 死代码）、`common/shadow_ubo.wgsl`、`shadow_build.wgsl`、`shadow_write.wgsl`、`shadow_write_mask.wgsl`，并接线 `gbuffer_composite.wgsl`、`transparent_forward.wgsl`、解耦 `cull.wgsl`。
  - **Rust 阴影四层重构**：删除旧 5 个大平文件（`shadow_map.rs` 652 行、`shadow_cascades.rs` 513 行等），拆建 `config/`（4 文件）、`resources/`（5 文件）、`passes/`（5 文件）、`port/`（3 文件）与 `shadow_gpu.rs`；扩展 `GpuTimer`（24 query/frame、6 段阴影子计时）、`Context`（`depthClamp`/`depthBiasClamp`/`D16` 能力探测）、`SceneAabbCache`、`overlay/tool_window/shadow.rs` 与 `remote/features/shadow.rs`。
