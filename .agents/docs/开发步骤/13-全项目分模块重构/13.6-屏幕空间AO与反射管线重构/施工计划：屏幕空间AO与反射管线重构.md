# 施工计划：屏幕空间 AO 与反射管线重构

> 所属步骤：[步骤 13：全项目分模块重构](../README.md) ｜ 段入口：[13.6 README](README.md) ｜ 总纲：[施工计划：全项目分模块重构总纲](../施工计划：全项目分模块重构总纲.md)
> 状态：⬜ 已立案（2026-12-15，纯文档，零代码改动）

**一句话说明**：本计划规划重构屏幕空间反射（`passes/reflection/` 8 文件 + 3 `.wgsl`）与屏幕空间 AO（`passes/ssao/` 7 文件 + 3 `.wgsl`），统一落地四层自治架构并根治全量审计实抓的 P0/P1 缺陷——修复 `ReflectionTargets::ensure` 漏清历史纹理引发的永久 VRAM 泄漏与越界写、消除 `reflection`/`ssao` 端口越界 panic、`ReflectionGpu::prepare` 收回 179 行 driver 逻辑、建 `SSR_PARAM_RANGES` 统一 5 项漂移、消除 `ssr.wgsl` 每像素 200 次冗余矩阵投影与天空 NaN、瘦身 565 行 `ssao_targets.rs`，并按总纲 D2 独立提交修复 `ssao_upsample.wgsl` 双边视深公式错误；本段不改变 SSR/SSAO 核心算法路线。

---

## 1. 覆盖范围与现役问题实证

覆盖目标：`src/render/passes/reflection/`（8）、`src/render/passes/ssao/`（7）、`src/driver/render_loop/prepare/{reflection,ssao}.rs`（2）、6 个 `.wgsl`（实证见[全量源码诊断报告 §3.6](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)）。

### 1.1 `passes/reflection/` 现役问题
- **P0 VRAM 泄漏与越界写**：`reflection_targets.rs:245-294` `ensure()` 在 resize 或切换 `scale` 时直接 `push` 新历史图却**忘记先调用 `self.history_color.clear(); self.history_depth.clear();`**，且中途构造失败未重置缓存尺寸——每次 resize/切 scale 都永久滞留旧历史显存并导致索引越界写错旧尺寸纹理！
- **driver 滞留与 `#[allow]`**：`driver/prepare/reflection.rs`（179L）滞留准备状态机，外泄 `prepare_parts_mut()`，共挂 3 处 `#[allow(clippy::too_many_arguments)]`（`reflection/` 2 处 + `driver/` 1 处）；历史帧翻转未移至 `on_submitted`。
- **热路径分配与冗余屏障**：`SsrFrameDraw::record` 堆分配屏障 `Vec`，且 `:206-211` 存在冗余 `barrier_compute`；初始化手写两次独立 submit 分别转布局与清零（未复用 `13.1` `one_shot_image`）。
- **端口越界 panic 与统计失真**：`reflection_port.rs:186,228` 未校验 `slot` 范围直接索引会 panic；`reflection_histogram` 仅一维步进采样且未过滤非有限值；`:663` 存在死方法 `device()`；UI 与 BRP 存在 5 项参数范围漂移；存在 `48 B push` / `一条 compute` / 反转 `delta` 等多处失真注释。
- **3 个 SSR `.wgsl` 性能与 NaN 缺陷**：`ssr.wgsl` 绑定未使用的 `albedo_tex`、声明死变量 `hit_uv`，且步进循环中重复计算 `mat4 × vec4` 导致每像素多算约 **200 次矩阵向量乘**（直接复用已有 `clip` 即可完全等价消除）；`ssr_resolve.wgsl` 存在 CRLF 混用与重复计算 `surf_c`；`reflection_composite.wgsl` 未在 L50 提前处理天空 `depth <= 1e-6`，对天空像素白做 9-tap 采样甚至引入 NaN。

### 1.2 `passes/ssao/` 现役问题
- **目录未四层化与 565 行样板膨胀**：`ssao_targets.rs`（565L）手工重复大量存储/采样图构造与一次性初始化样板；存在死 `#[derive(Resource)]` 与 `too_many_arguments`。
- **端口越界与未初始化读回**：`ssao_port.rs:76,103,159,163` 直接用外部 `slot` 索引（非法槽 panic），且在 `written == None` 时仍读取未写入槽位返回垃圾数据。
- **WGSL P0 数学 Bug（D2）与循环提速**：
  - `ssao_upsample.wgsl:29-37,63,79-83` 使用错误的 `clip_w(ndc_of(...))` 估算双边滤波深度差，且未对天空 `w = 0` 特殊隔离，导致前景与背景交界处双边权失效或渗边；正确反投影视深为 `1.0 / dot(inv_view_proj_row3, vec4(ndc, 1.0))`；
  - `ssao.wgsl:141-142` 在 12-tap 循环里执行两次完整 `mat4 × vec4`，可用单次点积位等价替代并删除死函数 `clip_w`。

---

## 2. 目标模块与目录结构

- `src/render/passes/reflection/`（标准四层）：
  - `mod.rs`（名片 + 窄门面）
  - `reflection_gpu.rs`（`ReflectionStage` + `ReflectionGpu`：`prepare`/`resize`/`on_submitted`，删 `prepare_parts_mut()` 与死 `device()`）
  - `config/settings.rs`（`ReflectionSettings` + `SSR_PARAM_RANGES` 唯一真源，彻底消灭 5 项 UI/BRP 漂移）
  - `resources/{targets,pipelines}.rs`（修复 `ensure()` 清空 + 失败回滚；复用 `13.1` `one_shot_image` 单次转布局+清零+收尾屏障）
  - `passes/{ssr_draw,frame_draw,scheduler}.rs`（栈数组 `[vk::ImageMemoryBarrier; 4]` / `[_; 2]` 零堆分配，去冗余 `barrier_compute`）
  - `port/{commands,stats}.rs`（强类型结构 + `PortError`，`slot` 范围校验 + 2D 4×4 有限值 `reflection_histogram`）
- `src/render/passes/ssao/`（标准四层）：
  - `mod.rs` + `ssao_gpu.rs`（`SsaoStage`/`SsaoGpu`，无死 `Resource` 与 `too_many_arguments`）
  - `config/settings.rs`（`SsaoSettings` + `SSAO_PARAM_RANGES`）
  - `resources/{targets,pipelines}.rs`（`ssao_targets.rs` 复用 `ColorTarget::new_storage_sampled` + `13.1` `one_shot_image`，从 565L 降至 `< 280`L）
  - `passes/{ssao_draw,frame_draw,scheduler}.rs`
  - `port/{commands,stats}.rs`（`slot` 边界守卫 + `written == None` 拦截）

---

## 3. 分任务施工拆解

### `13.6.1` 根治 `ReflectionTargets::ensure` P0 泄漏并按四层重构 `passes/reflection/`
1. **P0 修复**：在 `reflection_targets.rs:245-294` `ensure()` 构造新历史图前，先 `self.history_color.clear(); self.history_depth.clear();` 释放旧纹理，且在任何创建分支失败时将缓存尺寸置 `(0, 0)` 避免半建脏态；补写多轮 resize/切 `scale` 生命周期单测。
2. 按四层目录拆分 `passes/reflection/`，抽出 `SSR_PARAM_RANGES` 对齐 UI/BRP 全部 5 项参数边界。
3. 将 `driver/prepare/reflection.rs`（179L）逻辑收回 `ReflectionGpu::prepare`（`driver` 保留薄壳），删 `prepare_parts_mut()`、消除 3 处 `too_many_arguments`、把历史帧索引翻转迁至 `ReflectionGpu::on_submitted(slot)`。
4. `SsrFrameDraw::record` 改用固定栈数组 `[vk::ImageMemoryBarrier; 4]` / `[_; 2]` 零堆分配，移除 `:206-211` 冗余 `barrier_compute`；初始化改用 `13.1` `one_shot_image` 合并单次 submit。
5. 修复 `reflection_port.rs:186,228` `slot >= MAX_FRAMES_IN_FLIGHT` 越界 panic（返回 `PortError::InvalidParams`）；修复 `reflection_histogram` 为 2D 4×4 均匀采样并过滤 `!v.is_finite()`；删死方法 `device()` 与 3 处失真注释。

### `13.6.2` 优化与修复 3 个 SSR `.wgsl`
1. `ssr.wgsl`：移除未使用的 `albedo_tex` 绑定（同步核对 `SetLayoutDesc` 与 `DescriptorWriter`）与死变量 `hit_uv`；循环内直接复用已算好的裁剪空间坐标 `clip`，位等价省去每像素 ~200 次 `mat4 × vec4`。
2. `ssr_resolve.wgsl`：统一文件换行符为 LF 并复用已算 `surf_c`。
3. `reflection_composite.wgsl`：将天空早退 `if (depth <= 1e-6) { return base; }` 提前至 L50，消除天空像素 9-tap 空采样与潜在 NaN。

### `13.6.3` 按四层重构 `passes/ssao/`、瘦身 `ssao_targets.rs` 并修 `ssao_port` 越界
1. 按四层骨架重组 `passes/ssao/`，瘦身 `driver/prepare/ssao.rs`，清除死 `#[derive(Resource)]` 与 `too_many_arguments`。
2. `ssao_targets.rs` 切换使用 `ColorTarget::new_storage_sampled` 与 `13.1` `one_shot_image`，将 565 行压至 `< 280` 行。
3. 修复 `ssao_port.rs:76,103,159,163`：校验 `slot` 越界返回 `PortError::InvalidParams`，当 `written == None` 时返回 `PortError::NotReady` 杜绝垃圾读回。

### `13.6.4`（依 D2 独立提交）修复 `ssao_upsample.wgsl` 双边视深公式与 `ssao.wgsl` 等价提速
1. `ssao.wgsl:141-142`：将 12-tap 循环内的两次 `mat4 × vec4` 改为单次行点积等价表达式，并删除死函数 `clip_w`（此项为纯等价性能优化）。
2. **独立提交（受 D2 拍板控制）**：修复 `ssao_upsample.wgsl:29-37,63,79-83`，以 `1.0 / dot(inv_view_proj_row3, vec4(ndc, 1.0))` 计算精确线性视深并给天空像素设 `w = 0`，避免双边过滤跨越深度边界渗漏；保留同机位柱廊/拱门边缘 A/B 对比图核验。

---

## 4. 判定线草案

1. 自动化循环 resize 10 次 + SSR `scale` 0.5↔1.0 切换 10 次：VRAM 回归稳态零泄漏，Validation Layer + SyncVal **0 VUID / 0 SYNC-HAZARD**。
2. `reflection_port` 与 `ssao_port` 非法 `slot` 与未写入槽反例单测全绿，零 panic。
3. Sponza/Emerald release 1600×900 实测：`gpu_ssr_ms` 显著下降或持平、`gpu_ssao_ms` 下降或持平。
4. D2 批准下的 `ssao_upsample.wgsl` 修复附 A/B 读图验收记录，确认前景边缘 AO 清晰、天空无黑边。
5. `passes/reflection/` 与 `passes/ssao/` 零 `too_many_arguments`、零死 `Resource`、`cargo check/test/clippy -p ash_renderer --all-targets -- -D warnings` 全绿。

---

## 5. 边界（本段明确不做）

- 不重写 SSR 步进方案，不引入 Hi-Z 步进新算法或平面反射（外置条目 20）。
- 不修改 SSAO 半分辨率采样核分布与半径默认参数。
- 不在本段修改 `overlay/pages/{ssao,reflection}.rs`（`13.10` 统一切换消费本段 `SSR_PARAM_RANGES`）。

---

## 6. 待拍板点

- 关联 [总纲 D2](../施工计划：全项目分模块重构总纲.md#4-跨段待用户拍板事项d1d8开工前确认)：确认 `ssao_upsample.wgsl` 双边视深公式修复是否随本段独立提交并附 A/B 对照验收。

---

## 7. 风险与回退

- **风险**：`ssr.wgsl` 删去 `albedo_tex` 绑定若描述符槽号重排，可能波及 `SetLayoutDesc` 与 `registry` 测试。
- **应对**：先核对 `SSR_SET_DESC` 中 `albedo_tex` 槽号，同步更新 `SetLayoutDesc`、`DescriptorWriter` 与 `ssr.wgsl` 并跑通 `render/registry/tests.rs` 全量编译期反射互证。
- **回退**：`ReflectionTargets` P0 修复、SSR 重构与 WGSL 优化、SSAO 四层重构、`ssao_upsample.wgsl` 数学修复四笔独立提交，互不绑死。

---

## 8. 参考材料

- [全量源码诊断报告 §3.6](../全量源码诊断报告：ash_renderer全仓351文件分模块审计.md)
- [步骤 13 总纲](../施工计划：全项目分模块重构总纲.md)
- [画面功能视觉验证](../../../../rules/画面功能视觉验证.md)
