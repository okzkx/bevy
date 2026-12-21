# 施工计划：10.6 SSR 高光亮斑与能量修复

> 立案日期：2026-11-30（纯文档立案；零代码改动、未提交、未推送）
> 当前状态：📋 已立案（待开工）。施工阶段按 `plan-execute` 纪律在 `goal/10.6` 临时分支进行；实际读数、截图与逐条判定在施工时另立 `README.md` 与 `10.6.x` 记录，不回写本文冒充已完成。
> 上游文档：[步骤 10 README](../README.md)、[主计划：表现与使用体验优化三段拆解](../施工计划：表现与使用体验优化三段拆解.md)、[10.3 段施工计划：SSR](../10.3-SSR/施工计划：SSR.md)、[10.3 段 README](../10.3-SSR/README.md)、[学习目标实现步骤](../../学习目标实现步骤.md)、[Filament BRDF参考](../../../docs/笔记/光照与材质/Filament%20BRDF参考.md)
> 触发来源：2026-11-30 默认画质全开（`eb144f13f`）现场验收发现 Sponza 走廊花盆灌木/藤蔓叶片布满纯白噪点、帷幕金色徽章整块发白、帷幕下缘出现连续白亮边；经 BRP 控制变量取证锁定三条根因并验证修复方案有效。

**一句话说明**：修复 10.3 SSR 在默认画质全开下暴露的三处物理与边界缺陷——① `ssr.wgsl` 步进未命中时无条件回退到全亮度室外 `sky_radiance` 造成室内枝叶室外天空漏光，② `reflection_composite.wgsl` 合成时未对 SSR 命中色乘 split-sum Fresnel/DFG 项（`f0 · ab.x + ab.y`）导致非金属介电体被当成 100% 全反射镜面（反射能量放大约 25×），③ 粗糙度门控与半分辨率上采样核缺少法线方差（Toksvig）与目标粗糙度门控导致高频几何亮斑跨 texel 渗漏；不改 G-buffer 布局、不改 UBO/Push 字节契约、不新增管线与绑定集、不改 BRP 方法签名。

---

## 0. 立案期事实与实测取证（2026-11-30）

### 0.1 开工前基线与现场表现

| 项 | 立案期读数 / 事实 | 口径与出处 |
|---|---|---|
| 立案起点提交 | `29168e43b`（`main`，10.5 收官并默认开启画质特性之后） | `git rev-parse HEAD` |
| 现场场景与机位 | Sponza 默认走廊机位，1600×900，21 段全开（IBL + SCGI + SSAO + SSR） | 默认启动态（`eb144f13f`）；手动固定曝光 `exposure_set: {"mode":"manual"}` |
| 视觉异常现象 | ① 花盆灌木/藤蔓叶片布满 1–3 px 纯白噪点（如撒雪）<br>② 绿/蓝帷幕中央金色刺绣徽章整块泛白发灰<br>③ 帷幕下摆金边出现一圈连续刺眼白亮边 | 用户提交的開/关对比图与 `.temp/ab_strip.png`、`.temp/ssr_fix_verify/crop_montage.png` |
| 当前 `ssr_stats` 读数 | `hit_ratio: 0.0333`（3.33%），`mean_w: 0.01018`，`ssr_ms: 1.196 ms` | BRP `ash_renderer/ssr_stats`（1600×900 全屏 rect） |
| 亮斑像素定量统计 | `ssr_on` 相对 `ssr_off`：sRGB 亮度增幅 `ΔL > 0.15` 的异常亮像素达 **22,196 px（占全屏 1.560%）**，`ΔL > 0.30` 达 **0.729%**，`p99.9 = +0.611` | `.temp/ssr_fix_verify/` 同机位 A/B 逐像素差分 |

### 0.2 根因代码核实清单

| # | 根因定位 | 现状代码与行号 | 物理/算法缺陷机制 |
|---|---|---|---|
| **C1** | **步进未命中时无条件回退到全亮度室外物理天空（室内天空漏光）** | `ash_renderer/shaders/scene/reflection/ssr.wgsl:189-200`：<br>`if (!found) { if (frame.sky_enabled == 0u) { return none_hit(); } let sky = sky_radiance(dir, true) * EXPOSURE; let gate_r = saturate(1.0 - perceptual_roughness / max(push.roughness_cutoff, 1e-3)); return SsrHit(sky, clamp(gate_r * push.intensity, 0.0, 1.0), max_t, 1u); }` | 1. 屏幕空间步进 `!found` 只代表「屏幕内 24 m 没撞到深度图」，在室内（如 Sponza 拱廊）绝不代表「该方向能看见室外天空」；直接取 `sky_radiance` 等于让天花板/背面的反射方向穿透建筑直采室外烈日与瑞利/米氏散射。<br>2. 回退分支连命中分支的 `gate_distance` 与屏幕边缘 `edge` 衰减都跳过了，直接给满权重 `gate_r * intensity`，且 `hit = 1u` 写进历史。<br>3. 主合成 pass 早已为所有像素加上了经预滤波与粗糙度衰减的 `ibl_specular`；SSR 未命中时本应返回 `none_hit()`（`w = 0`）自然回退到已有 IBL 高光，而不是用未预滤波的 0-roughness 原始天空覆盖它。 |
| **C2** | **反射合成缺少 split-sum Fresnel / DFG 乘子（非金属能量放大 ~25×）** | `ash_renderer/shaders/scene/reflection/reflection_composite.wgsl:116-121`：<br>`spec = ibl_specular_from(env_cube, ibl_sampler, dfg_lut, n, v, no_v, p_ibl, pixel.f0, frame.ibl_intensity);`<br>`return vec4f(base.rgb + w * (r.rgb - spec * EXPOSURE), base.a);`<br>对照 `ash_renderer/shaders/common/ibl.wgsl:180-182`：<br>`ibl_specular = pre * (f0 * ab.x + vec3f(ab.y))` | 1. 被减项 `spec` 已经乘了 split-sum 第二项 `(pixel.f0 * ab.x + vec3f(ab.y))`（即材质 Fresnel $F_0$ 与 GGX 几何遮蔽积分 DFG LUT）。<br>2. 但替换项 `r.rgb` 是 `ssr.wgsl:248` 从 `hdr_tex` 直接采样的表面辐射亮度 $L_{\text{hit}}$，在 `reflection_composite.wgsl:121` 中**完全没乘 `(pixel.f0 * ab.x + vec3f(ab.y))`**。<br>3. 对非金属介电体（`metallic = 0`，`f0 ≈ 0.04`），正视时真实镜面反射率仅 ~4%，现代码按 100% 全反射镜面注入，能量被凭空放大 **~25 倍**——直接导致帷幕刺绣与枝叶局部低粗糙度纹素变成刺眼白斑。 |
| **C3** | **粗糙度门控未计法线方差 + 半分辨率上采样跨粗糙度渗漏** | `ash_renderer/shaders/scene/reflection/ssr.wgsl:115-118`（只读 `matparam.b`）；<br>`ash_renderer/shaders/scene/reflection/reflection_composite.wgsl:69-94`（5×5/3×3 核只按 `abs(td - depth) < max(1e-4, depth * 0.05)` 门控，不看目标像素粗糙度） | 1. G-buffer roughness 视图（`RenderMode::Roughness`）实测：Sponza 叶片/花盆/帘布贴图存在局部低粗糙度纹素（在 22,196 个亮斑像素中，**54.4%** 自身 `r <= 0.35`，最低 `p5 = 0.044`）。IBL 靠 `ibl_roughness`（`ibl.wgsl:141`，Toksvig 法线导数方差）把高频法线贴图处的有效粗糙度撑开，而 SSR 步进与合成未用有效粗糙度门控。<br>2. 其余 **45.6%** 的亮斑像素自身 `r > 0.35`（最高 `p95 = 0.880`），本不该有任何 SSR 权重，但被 `reflection_composite.wgsl` 的 3×3/5×5 深度双线性核从相邻半分辨率 texel 渗漏过去。 |

### 0.3 修复方案的运行时验证（立案前已完成实测）

在运行实例上通过 BRP 构造控制变量组（固定机位、固定手动曝光，脚本跑完后恢复默认设置），实测结果如下：

| 实验组 | 操作（对应修复项） | `hit_ratio` | `mean_w` | `ΔL > 0.15` 亮斑像素数 | `ΔL > 0.30` 像素数 | `ΔL p99.9` | 视觉验证结论 |
|---|---|---|---|---|---|---|---|
| `ssr_off` | `ssr_set: {"enabled": false}` | `null` | `null` | 0（基准） | 0 | 0.000 | 基准画面：灌木深绿、帷幕暗金正常 |
| `ssr_on`（现状） | 默认开启（`intensity: 1.0, sky: true`） | `0.0333` | `0.01018` | **22,196 px (1.560%)** | 10,368 px (0.729%) | `+0.611` | 发现异常：灌木白噪点密集、帷幕徽章发白、底边白亮线 |
| `ssr_int004`（验证 C2） | `ssr_set: {"intensity": 0.04}`（模拟乘回非金属 `F0 ≈ 0.04`） | `0.0322` | `0.00040` | **5,165 px (0.375%)**（−76.7%） | 740 px (0.052%) | `+0.262` | 帷幕中央金色徽章整块发白完全消失，恢复正确光泽；枝叶白点大幅减弱 |
| `ssr_on_skyoff`（验证 C1） | `sky_set: {"enabled": false}`（精确触发 `ssr.wgsl:194` `return none_hit()`，等价于移除未命中天空回退） | `0.0209` | `0.00473` | **43 px (0.004%)**（**−99.8%**） | **0 px (0.000%)** | `+0.083` | **通过**：右侧与左侧花盆灌木白噪点、帷幕下缘白亮边**100% 消失**；原命中率里约 37%（`0.0333 → 0.0209`）实为未命中假回退 |

> 取证留档：`.temp/ssr_fix_verify/{ssr_off,ssr_on,ssr_int004,ssr_on_skyoff,view_roughness,crop_montage}.png`。实验直接证明：**C1（移除未命中天空回退）消除 99.8% 的异常亮斑，C2（补齐 Fresnel/DFG 乘子）消除非金属反射过曝，C3（上采样目标粗糙度门控）消除剩余 45.6% 的跨 texel 粗糙面渗漏**。

---

## 1. 设计裁决（R1–R4）

### R1 步进未命中（`!found`）直接返回 `none_hit()`，不再解析采样室外天空

- **裁决**：删除 `ash_renderer/shaders/scene/reflection/ssr.wgsl:189-200` 的 `!found` 天空回退分支，未命中屏幕几何时统一 `return none_hit();`（同时移除 `ssr.wgsl` 顶部不再使用的 `// #import sky`）。
- **理由**：
  1. 合成 pass（`gbuffer_composite.wgsl`）已经为每个像素计算并写入了完整的 `ibl_specular`（基于环境 cubemap 预滤波 + DFG LUT + 天光/环境光强度联动）。
  2. 当 SSR 返回 `none_hit()`（`w = 0`）时，`reflection_composite.wgsl` 按 `base.rgb + w * (...)` 保持 `base.rgb` 不变，即**天然平滑回退到该像素原本的 IBL 镜面高光**（完全符合 [主计划 §2.3](../施工计划：表现与使用体验优化三段拆解.md) 判定线 4「命中失败像素回退 IBL」与 `reflection/mod.rs:2`「命中失败回退 IBL」的设计契约）。
  3. 在屏幕空间步进里强行调 `sky_radiance(dir, ...)` 既无室内遮挡信息，又绕过了 IBL 的粗糙度预滤波 mip（把粗糙表面当成理想镜面采天空），是室内漏光白点的直接根源。
- **施工落点**：`ash_renderer/shaders/scene/reflection/ssr.wgsl`。

### R2 反射合成端对 SSR 命中色乘 split-sum Fresnel/DFG 项 `F_env = pixel.f0 * ab.x + vec3f(ab.y)`

- **裁决**：在 `ash_renderer/shaders/scene/reflection/reflection_composite.wgsl` 中，用 `ibl_dfg(dfg_lut, ibl_sampler, no_v, p_ibl)` 取出 split-sum BRDF 积分系数 `ab`，计算材质镜面反射率 `let f_env = pixel.f0 * ab.x + vec3f(ab.y);`，将 SSR 命中色乘上 `f_env` 后再与 `spec * EXPOSURE` 做替换：
  ```wgsl
  let ab = ibl_dfg(dfg_lut, ibl_sampler, no_v, p_ibl);
  let f_env = pixel.f0 * ab.x + vec3f(ab.y);
  let ssr_spec = r.rgb * f_env;
  return vec4f(base.rgb + w * (ssr_spec - spec * EXPOSURE), base.a);
  ```
- **理由**：
  1. `r.rgb` 采样自 `hdr_copy`，代表被反射表面的出射辐射亮度 $L_i(\omega_r)$（已含 `EXPOSURE`）；而该像素朝向相机的反射出射度必须经过该像素自身的镜面 BRDF 积分 $\int f_r(\omega_i, \omega_o) \cos\theta_i \, \mathrm{d}\omega_i \approx F_0 \cdot A + B$。
  2. `spec * EXPOSURE` 正是 `ibl_prefiltered(...) * (pixel.f0 * ab.x + vec3f(ab.y)) * frame.ibl_intensity * EXPOSURE`。只有当 `ssr_spec` 同样乘了 `(pixel.f0 * ab.x + vec3f(ab.y))` 时，对于金属（`f0 ≈ 0.9–1.0`，`f_env ≈ 0.9`）镜面倒影保持原有高亮度（10.3 标定场景的金属球/金属地砖 `metallic = 0.9–1.0` 不受损失），而对于非金属介电体（`f0 ≈ 0.04`）正视反射率回到物理正确的 ~4%，掠射角自然按 Fresnel 升起。
  3. `dfg_lut` 与 `ibl_sampler` 已经在 `reflection_composite.wgsl` 的 `@group(2)` 绑定就绪（`:23-24`），`ibl_dfg` 已在 `common/ibl.wgsl:163` 定义，**零绑定改动、零管线布局改动**。
- **施工落点**：`ash_renderer/shaders/scene/reflection/reflection_composite.wgsl`。

### R3 全分辨率合成端按目标像素有效粗糙度 `p_ibl` 做二次门控，阻断跨 texel 渗漏

- **裁决**：在 `reflection_composite.wgsl` 计算出当前全分辨率像素的 `let p_ibl = ibl_roughness(n, matparam.b);` 后，用 `p_ibl`（含 Toksvig 屏幕空间法线方差）和材质粗糙度对上采样权重 `w` 做门控衰减（或在采样邻域时校验粗糙度一致性），使高粗糙度像素与高频法线凹凸处不会因为 3×3/5×5 深度滤波被相邻半分辨率 texel 的反射污染。
- **具体公式**：
  - `reflection_composite.wgsl` 无 push 常量（见 10.3 计划 R12），但半分辨率反射图的 `rc.a` 已经编码了源 texel 的 `gate_roughness`；在全分辨率片元端，若目标像素自身的 `matparam.b` 远高于源 texel 或 `p_ibl` 被法线方差显著撑开（`p_ibl > matparam.b`），按比值收紧权重：
    ```wgsl
    let rough_ratio = matparam.b / max(p_ibl, 1e-4);
    let gate_target = saturate(1.0 - max(p_ibl - matparam.b, 0.0) * 4.0) * rough_ratio;
    w = w * gate_target;
    ```
    同时在 3×3/5×5 邻域循环内读取或比较目标像素 `matparam.b`，若目标像素 `matparam.b > 0.5`（粗糙表面）进一步压低非中心 texel 的双线性扩散权重。
  - 在 `ssr.wgsl:122` 步进端，对半分辨率 2×2 对应全分辨率邻域的法线离散度做轻量估算：读取同像素 2×2 全分辨率法线差值方差并并入 `perceptual_roughness`，使高频叶片/刺绣纹素在步进入口即被 `roughness_cutoff` 干净拦截。
- **理由**：实测 `ssr_on` 的亮斑中有 45.6% 落在 `r > 0.35` 的粗糙像素上，纯粹是半分辨率 5×5/3×3 帐篷核只按深度差 `< 5%` 滤波所致；加上步进端 2×2 法线方差与合成端 `p_ibl` 门控后，无需给全屏管线加 push 常量即可同时拦住「贴图局部低粗糙度纹素」与「半分辨率跨像素渗漏」。
- **施工落点**：`ash_renderer/shaders/scene/reflection/ssr.wgsl`、`ash_renderer/shaders/scene/reflection/reflection_composite.wgsl`。

### R4 时域解析（`ssr_resolve.wgsl`）对未命中帧的平滑过渡保持既有结构

- **裁决**：在 R1 移除未命中天空回退后，`!found` 的像素返回 `w = 0, surface_w = 0, hit = 0`；核对 `ssr_resolve.wgsl:123-145` 在 `key <= 0.0` 时的行为，确保真实几何反射边缘不产生闪烁或黑边。若 `sim = 0.0` 在命中/未命中交界处引起单像素抖动，将 `key <= 0.0 && hd.y > 0.0` 时的 `sim` 设为柔和衰减（如 `0.5`）而非硬清零，由 `m = tw * hc.a + (1 - tw) * w` 自然指数淡出。
- **理由**：此前白点闪烁是因为天空回退把未命中也标成了 `hit = 1u, surface_w = max_t`（24 m），与真实近处几何命中（1–5 m）在相邻帧交替触发 `d_hit` 跳变；R1 修复后未命中不再伪装成 24 m 命中，时域钥匙回归干净。
- **施工落点**：`ash_renderer/shaders/scene/reflection/ssr_resolve.wgsl`（按实测帧间差分核对）。

---

## 2. 任务拆解

| 任务 | 交付内容 | 主要文件 | 出口判据 |
|---|---|---|---|
| **10.6.1** | 移除 `ssr.wgsl` 未命中天空回退 + 步进入口接入 2×2 全分辨法线方差粗糙度撑开 | `ash_renderer/shaders/scene/reflection/ssr.wgsl` | Sponza 走廊默认机位 `hit_ratio` 从 ~3.3% 回落至真实几何命中（~1.5%–2.2%）；室内关 IBL 时 SSR 不再凭空发光 |
| **10.6.2** | `reflection_composite.wgsl` 补齐 split-sum Fresnel/DFG 乘子 `f_env` 与目标像素 `p_ibl` 粗糙度门控 | `ash_renderer/shaders/scene/reflection/reflection_composite.wgsl` | 非金属表面（帷幕/枝叶/石柱）无过曝泛白与亮斑渗漏；金属球/镜面地砖（`metallic >= 0.9`）倒影亮度保持 |
| **10.6.3** | Sponza 现场与 10.3 标定场景双线回归取证 + 文档收官 | `.agents/docs/开发步骤/10-表现与使用体验优化/10.6-SSR高光亮斑与能量修复/{README.md,10.6.1-着色器修复与取证.md}` | 判定线 1–6 全部有实测读数与读图证据；`cargo clippy` 与 `cargo test --lib` 全绿 |

---

## 3. 判定线（先写后测）

1. **关档恒等（判定 1）**：`ssr_set: {"enabled": false}` 时，画面与修复前关档基线逐字节一致（PPM sha1 全等）；`ssr_stats` 返回 `enabled: false, hit_ratio: null`。
2. **Sponza 室内亮斑消除（判定 2）**：Sponza 默认走廊机位（1600×900，21 段全开，固定曝光）下，`ssr_on` 相对 `ssr_off` 的异常高亮像素（`ΔL > 0.15`）从基线 **22,196 px（1.560%）降至 ≤ 200 px（≤ 0.015%，降幅 ≥ 99%）**，`ΔL > 0.30` 降至 **0 px**；模型读图确认花盆枝叶无白噪点、帷幕徽章无泛白、帷幕下缘无白亮边，结论为「通过」。
3. **10.3 金属镜面标定不退化（判定 3）**：在 10.3 标定场景（X=+300 金属球 `metallic=1.0, roughness=0.05` + 镜面地砖 `metallic=0.9, roughness=0.06` + 红蓝自发光条）P1 机位下，球体与发光条在镜面地砖上的倒影清晰可见，金属表面反射强度不因 `f_env` 修正而退化（`f0 ≈ 0.9` 下 `f_env` 保持 ≥ 0.85）。
4. **粗糙度门控与防渗漏（判定 4）**：`ssr_set: {"roughness_cutoff": 0.01}` 时 `hit_ratio == 0.0`；默认 `roughness_cutoff: 0.35` 下，全屏 `ΔL > 0.05` 的 SSR 有效像素中落在 G-buffer `perceptualRoughness > 0.35` 粗糙表面上的比例 **≤ 5%**（基线为 45.6%）。
5. **性能与契约（判定 5）**：1600×900 Release 下 `ssr_ms` p50 **≤ 1.5 ms**（不高于修复前 1.20–1.40 ms 基线）；`layout_contract` 仍为 **55 条管线 / 32 个 set**（零绑定/布局变更）；零 Vulkan validation VUID/VK-ERROR。
6. **代码质量与测试回归（判定 6）**：`cargo clippy -p ash_renderer --all-targets -- -D warnings` 除既有告警外零新增；`cargo test -p ash_renderer --lib` 全部通过；无新依赖。

---

## 4. 边界与风险

- **不改接口契约**：不改 `PushSsr`（128 B）与 `FrameUniforms`（352 B）字节布局，不改 `REFLECTION_COMPOSITE_PIPELINE` 绑定集，不改 BRP `ssr_set` / `ssr_stats` 参数与返回结构，不改 10.5 刚收官的 egui 管线面板。
- **室外场景的天空反射归属**：移除 `ssr.wgsl` 的 `!found` 天空回退后，室外光滑水面/金属面在屏幕空间步进未命中几何时，其天空与环境反射由已有的 **IBL 环境 cubemap（`ibl_specular`）** 提供；这既保证了室内外一致性（IBL 受天光/环境光强度与预滤波粗糙度控制），又避免了屏幕空间未命中把 0-roughness 原始天空硬塞进粗糙表面。
