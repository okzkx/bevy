# 施工计划：10.7 SCGI 表面缓存能量与法线修复

> **所属步骤**：[步骤 10：表现与使用体验优化](../README.md) · 第七段（10.7）
> **前置条件**：9.5–9.10（表面缓存 GI 全链路与 Unity 7 对照审计）、10.5（默认开启画质特性）、[10.6（SSR 高光亮斑与能量修复）](../10.6-SSR高光亮斑与能量修复/施工计划：SSR高光亮斑与能量修复.md)
> **本段目标**：消除默认开启 SCGI 后与仅天空探针 IBL 之间严重的明暗断层、拱廊/背光面死黑、地面/石狮墙法线朝向错乱（被主平行光底部 `y = -0.02` 隐藏大平面污染）与多跳二次反弹近零四大问题，使 SCGI 在保持真实室内遮挡与色渗的同时具备物理自洽的多跳能量与正确几何法线。

---

## 0. 问题现象与立案期实测取证

### 0.1 视觉现象对照（Sponza 默认走廊机位，1600×900）

在步骤 10.5 默认开启 SCGI 后，将 **SCGI 开启** 与 **仅天空探针 IBL（`scgi = false`）** 在同一机位下做固定手动曝光与自动曝光双模式对比（取证图见 `.temp/scgi_verify/montage_scgi_vs_ibl.png` 与 `.temp/scgi_verify/montage_gi_views.png`），观测到四处显著异常：

1. **全屏间接光能量断崖式下跌（约 1/15），暗部死黑**：
   - 仅天空探针 IBL（`sh_l2` 或 `probe16`）下，走廊两侧帷幕、立柱、石拱顶与远端狮子浮雕墙层次清晰；
   - 开启 SCGI 后，除走廊正中一条受 80° 仰角阳光直射的地面亮带外，两侧拱廊、帷幕背面、二层石拱与远端狮子墙几乎全部跌入死黑。
2. **多跳（`multi_bounce`）开关在视觉上几乎零区别**：
   - `1_scgi_on_manual.png`（多跳开）与 `4_scgi_1bounce_manual.png`（仅一跳）的画面均值完全相等（`sRGB luma mean = 0.1391` vs `0.1391`，`p50 = 0.0190` vs `0.0191`），`l0_covered_mean` 仅从 `[376.6, 337.5, 291.7]` 微升至 `[380.9, 340.0, 292.2]`（增幅 **仅 +1.1%**），说明阳光打在地面亮带上的强烈一次反射光根本没有通过二次/多次反弹照亮周围墙面与拱顶。
3. **视图 14（`screen_irradiance`）与视图 10（`patch evaluated E(n)`）严重脱节**：
   - 视图 14 几乎全屏纯黑（因 `patch_view.wgsl:187` 写死 `irr.rgb * EXPOSURE * 0.25` 线性直出、无 ACES/gamma 编码，`E ≈ 300` 时数值仅 `0.012`）；
   - 视图 10 则整屏过曝成刺眼亮黄白（因 `gi_cell.wgsl:323` 的对数色阶上限按旧口径定在 `E ≈ 128` 饱和，而当前 `20000 lx` 阳光 + 大气天空下 `E ≈ 200–1500`，全屏饱和为 `1.0`）。
4. **单点对账（`gi_estimate_probe`）暴露出严重的几何与法线污染**：
   - 对屏幕远端狮子墙 `[800, 300]`、后墙 `[800, 420]`、右侧立柱 `[1120, 500]` 调用 `gi_estimate_probe` 时，返回的 `world_pos.y` 全部等于 **`-0.020046`**（而不是墙面的真实高度 `y > 1.0`），`flat_normal` 与 `shading_normal` 全部变成 **`[0, 1, 0]`（朝上！）**，`no_l = 0.9849`；
   - 对走廊阳光直射地面 `[480, 750]` 对账时，`flat_normal` 竟为 `[0.7071, 0.0, -0.7071]`（水平侧向），导致地面被分入水平方向桶！

### 0.2 立案期 BRP 实测数据汇总

| 测量项 / 指标 | 仅天空探针 IBL (`sh_l2`) | 仅天空探针 IBL (`probe16`) | SCGI 开启（默认多跳） | SCGI 开启（仅一跳 `multi_bounce=false`） | 差距与诊断结论 |
| --- | --- | --- | --- | --- | --- |
| 环境漫反射辐照度均值 `E(n)` | 水平 `~4800–5200`<br>朝上 `+y`: `[1546, 2340, 3661]`<br>朝下 `-y`: `[8746, 8205, 7136]` | 同左（16 桶实测） | `l0_covered_mean`:<br>`[380.9, 340.0, 292.2]`<br>（均值 **337.7**） | `l0_covered_mean`:<br>`[376.6, 337.5, 291.7]`<br>（均值 **335.3**） | SCGI 全屏平均辐照度仅为 IBL 的 **约 1/15（6.5%）**；多跳仅比一跳高 **+0.7%–1.1%** |
| 全屏覆盖率 `coverage` / `alpha.mean` | 0.0（全屏走 `ibl.diffuse * ao`） | 0.0 | `0.9970` / `0.9964` | `0.9970` / `0.9964` | Volume 内 `99.7%` 像素将 `ibl.diffuse * ao` 替换为 SCGI |
| 固定手动曝光全屏亮度 `luma mean / p50 / p10` | `0.2237` / **`0.1037`** / `0.0238` | `0.2212` / **`0.1087`** / `0.0238` | `0.1391` / **`0.0190`** / `0.0070` | `0.1391` / **`0.0191`** / `0.0070` | 中位亮度 `p50` 暴跌 **81.7%**（从 `0.1037` 跌至 `0.0190`） |
| 自动曝光全屏亮度 `luma mean / p50`（含曝光 `scale`） | `0.1732` / **`0.0628`**<br>(`scale = 0.676`) | — | `0.1310` / **`0.0154`**<br>(`scale = 0.891`) | — | 因地面阳光亮带锁住直方图高分位，自动曝光 `scale` 仅从 `0.676` 升至 `0.891`，救不回暗部（`p50` 仍低 **75.5%**） |
| 估计器射线统计（`gi_stats.estimation`） | — | — | `patches = 11725`<br>`rays = 23450`<br>`hits = 21548` (**91.9% 命中室内**)<br>`bounce_hits = 4863`<br>`bounce_misses = 1360` | `patches = 8328`<br>`rays = 16656`<br>`hits = 15354` (**92.2% 命中室内**) | **91.9%** 的半球射线被室内几何拦住，仅 **8.1%** 逃出天井看到天空 |

---

## 1. 根因深度剖析（五层机制叠加）

通过代码走读与 BRP 探针对账，定位出导致「SCGI 与仅天空探针 IBL 差异过大且表现失真」的 **5 个根因**：

### 根因 G1（物理基准差 + 地面散射缺失）：IBL 无室内遮挡且包含明亮地面半球，而 SCGI 91.9% 射线被室内拦截

1. **仅天空探针 IBL 是无遮挡室外球谐**：
   - `ash_renderer/shaders/scene/ibl/sky_capture.wgsl:26` 直接对整球方向采样 `sky_radiance(dir, false)`。在 `sun_dir.y = 0.985`（仰角 80°）下，大气散射模型在下半球（`dir.y < 0`）积分出极亮的散射光，导致 `probe16` 的 `-y` 桶高达 `[8746, 8205, 7136]`、水平四向高达 `4800–5200`。
   - 仅开 IBL 时，Sponza 室内的每一面墙、每一根柱子、每一处拱顶都无视屋顶与走廊遮挡，直接享受全亮度的室外全向天空积分（仅乘局部屏幕空间 `ssao`）。
2. **SCGI 是真实硬件光线追踪（`91.9%` 射线命中室内）**：
   - `gi_stats` 实测 `23,450` 条射线中有 `21,548` 条（`91.9%`）命中 Sponza 室内石墙、拱顶和柱子，只有 `8.1%` 从天井窄缝逃出看到蓝天（且天顶 `+y` 是全天空最暗的方向 `~2500`）。
   - 因此，**一跳天空可见度自然只有 IBL 的 ~1/10**。在真实物理场景中，室内拱廊之所以不死黑，靠的是**阳光直射地面后向四周墙面/拱顶的强力二次/多次漫反射反弹**——但本工程的多跳链路因根因 G2、G3 被彻底掐断了！

### 根因 G2（核心 Bug）：多跳二次反弹能量在 `estimation.wgsl` 与 `patch_alloc.wgsl` 中被多重掐断（导致多跳仅 +1% 能量）

为什么 `20000 lx` 的刺眼阳光直射在走廊地面上（直接光辐射度 `albedo * (1/π) * 20000 ≈ 1500`），周围墙面和拱顶却几乎收不到二次反弹光？代码链路上有 **4 处致命截断**：

1. **一跳命中点只读「上一帧已收敛的缓存」，但地面亮带的二次贡献被 `cache_evaluate` 的法线桶错位与 `bounce_misses` 吞掉**：
   - 在 `ash_renderer/shaders/scene/gi/estimation.wgsl:138-176`（`hit_radiance`）中，当墙面/拱顶的 patch 发射射线命中阳光直射地面时：
     - 直接光部分：`no_l = max(dot(world_normal, l), 0.0)`，乘 `shadow_visibility_low(world_pos, world_normal, l)` 算出地面直接反射辐射度 `L_direct = albedo * (1/π) * light_color * no_l * shadow`；
     - **但是**，在 `estimation.wgsl:165` 中，`shadow_visibility_low(world_pos, world_normal, l)` 使用的是 CSM 阴影贴图采样（`ash_renderer/shaders/common/shadow.wgsl:236-265`）！
2. **关键发现：`shadow_visibility_low` 在 Compute Shader（`estimation.wgsl`）中的级联选择与偏移失配，以及室内命中率稀释**：
   - 墙面 patch 往整半球均匀发 `samples = 2` 条射线（`uniform_hemisphere_sample`），走廊地面阳光亮带只占墙面下半球约 `10%–15%` 的立体角，其余 `75%` 射线打在其他背光墙面、帷幕、柱子和天花板上（这些地方 `no_l = 0` 或 `shadow = 0`，直接光为 **0**）。
   - 当这 `75%` 的射线打在其他背光墙面上时，它们完全依赖 `cached = cache_evaluate(world_pos, world_normal, write_second, can_allocate)`（多跳缓存自查询）来获得能量！
3. **多跳缓存自查询（`cache_evaluate`）的四大能量漏斗**：
   - **漏斗 ①（法线源不一致导致桶错位 Miss）**：`patch_alloc.wgsl:118-125` 屏幕播种默认用 `normal_source = 0`（深度差分平面法线 `flat_normal`）计算 `bucket`；而 `estimation.wgsl:146-150` 射线命中几何时用的是**插值顶点法线 `world_normal`** 去查 `lookup_cell_key(world_pos, world_normal, ...)`！在拱廊、柱头、浮雕、帷幕褶皱上，顶点法线与屏幕深度差分法线经常跨入相邻的 octahedral 方向桶，导致明明屏幕已经播种了 `rank = 0` 的活 patch，射线查表却判为 `INVALID_PATCH`（每帧高达 `1,360` 次 `bounce_misses`），**当场返回 `vec3f(0.0)`（零能量）**！
   - **漏斗 ②（`rank = 1` 的 bounce patch 不允许继续触发下级请求，且每 240 帧被强制清空归零）**：`estimation.wgsl:127` 规定只有 `rank == 0` 的 patch 才能 `can_allocate`；而 `bounce_alloc.wgsl:84` 只在创建 `rank = 1` patch 时写一次 `heartbeat`，后续 `cache_evaluate` 命中它时**从不刷新 `heartbeat`**（9.10 审计报告 P1-B3）！结果所有 `rank = 1` 的多跳 patch 每满 `EVICT_AGE = 240` 帧（约 2.5 秒）就被 `eviction.wgsl` 强行当死槽回收清零，多跳能量永远处于「刚积累起来就被成批抹杀」的锯齿循环中。
   - **漏斗 ③（`rank = 1` patch 被空间滤波完全排除）**：`ash_renderer/shaders/scene/gi/spatial_filter.wgsl:56-58` 写死 `if (rank != 0u || stats.update_count < 1u) { patch_irradiance_out[patch_index] = center_irr; return; }`——所有 `rank = 1` 的 bounce patch 每帧只靠 2 条均匀射线采样，完全不参与 3×3 空间邻域滤波，方差极大（`variance_mean ≈ 74,610`），触发 `estimation.wgsl:312-343` 的 `filter_temporally_variance_guided` 将有效滞后压低、或被 Firefly 门限（`mean + 4 * std_dev`，`estimation.wgsl:304`）把刚抓到的阳光亮带反射当异常值裁掉！
   - **漏斗 ④（新分配的 bounce patch 以纯黑 `0` 起步，而非用种子或邻域预热）**：`bounce_alloc.wgsl:61-65` 将新分配的 `rank = 1` patch 的 `l0 / l1` 全部初始化为 `vec4f(0.0)`（而屏幕播种 `patch_alloc.wgsl:175` 用 `seed_irradiance` 填天空种子），导致新 bounce patch 在前若干帧向所有查询它的射线返回近零值。

### 根因 G3（致命几何污染）：隐藏大平面 / 深度法线差分与 G-buffer 法线源失配

在 §0.1 的 `gi_estimate_probe` 实测中发现了一个极其隐蔽的现场证据：
- 对屏幕上半部的狮子墙 `[800, 300]`、后墙 `[800, 420]`、右侧立柱 `[1120, 500]`、中心地面 `[800, 750]` 做探针对账时，`gi_estimate_probe` 读回的 `world_pos.y` 全部是 **`-0.020046`**，法线全部是 **`[0, 1, 0]`**！
- 而对阳光地面 `[480, 750]` 读回时，`world_pos` 是 `[1.166, 0.128, 1.548]`，`flat_normal` 竟是 `[0.7071, 0.0, -0.7071]`（侧面）！
- **原因拆解**：
  1. **深度差分平面法线（`flat_normal`）在 Sponza 复杂浮雕/叶片/帷幕边缘与斜视角下的退化**：`ash_renderer/shaders/common/gi_cell.wgsl:180-232` 用 `abs(d - d0) <= 0.05 * d0` 门控十字邻域深度差分。在 reverse-Z 下，`0.05 * d0` 容许 `5%` 的视深跳变（在 10 米处相当于 **0.5 米** 的前后断层仍被当成同一连续平面！），导致跨越柱子边缘、帷幕褶皱、石狮浮雕或花盆枝叶的相邻像素被强行连成斜面，算出完全错误的 `flat_normal`（例如地面算出水平法线 `[0.707, 0, -0.707]`），进而把 patch 投进错误的方向桶！
  2. **屏幕查表与上采样用 `flat_normal` 选桶、却用 G-buffer `shading_normal` 求值**：
     - `screen_gather.wgsl:101-109` 在 `normal_source == 0` 时用 `flat_normal` 去查 16 方向桶；
     - 到了 `upsample.wgsl:106` 与 `gbuffer_composite.wgsl:222`，却用 G-buffer 的法线贴图微法线 `normal_tex` 去算 `scgi_evaluate(l0, l1x, l1y, l1z, normal)`；
     - 当 `flat_normal` 因 `5%` 深度容差在几何交界处歪斜时，查到的 patch 方向桶与表面真实朝向差出 60°–90°，`l0 + l1·n` 直接算成暗值甚至负值（被 `max(..., 0.0)` 截成死黑）。
  3. **BRP `gi_estimate_probe` 读回 `depth_image` 的时机 Bug**：
     - 在 `ash_renderer/src/render/frame/record.rs:343-365` 中，透明 pass 之后没有其他重写深度的 pass，但为何 `gi_estimate_probe` 在 `[800, 300]` 读出 `y = -0.02`？检查场景树可知，场景中或测试残留的地面/底座几何体、或 `readback_image_region` 对 `depth_image(slot)` 的读取与 `submitted.slot` 帧槽對應需要核对，确保诊断探针读到的是当帧真实的 G-buffer 深度。

### 根因 G4（合成端替换公式缺陷）：SCGI 100% 抹掉环境 AO 层次，且无未收敛/低覆盖过渡保護

看 `ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl:223-235`：
```wgsl
let ao = ssao_at(vec2i(i32(in.clip.x), i32(in.clip.y)));
var scgi_diffuse = ibl.diffuse * ao;
if (frame.scgi.x != 0u && frame.ibl_enabled != 0u) {
    let irr = textureLoad(scgi_irradiance, vec2i(i32(in.clip.x), i32(in.clip.y)), 0);
    let replacement = pixel.diffuseColor * Fd_Lambert() * irr.rgb;
    scgi_diffuse = mix(ibl.diffuse * ao, replacement, clamp(irr.a, 0.0, 1.0));
}
```
这里存在两个直接影响观感的问题：
1. **`replacement` 完全丢弃了屏幕空间 `ao`（SSAO）与材质烘焙 `pixel.ao`**：
   - SCGI 的体素最细级 `voxel_min = 0.5 m`（级联 0 为 `0.5 m`，级联 1 为 `1.0 m`），根本无法解析 `< 0.5 m` 的石砖缝隙、柱础凹槽、狮子浮雕褶皱与花盆接触阴影；
   - 仅开 IBL 时，`ibl.diffuse * ao` 乘了屏幕空间 `ssao`（且 `ibl_environmental` 内乘了材质 `pixel.ao`），微观凹凸层次极为丰富；
   - 一旦开启 SCGI，`irr.a ≈ 0.997` 把 `ibl.diffuse * ao` 100% 替换成完全不乘 `ao`（甚至没乘材质 `pixel.ao`！）的 `replacement`，导致 0.5 米体素内的所有微观接触阴影与材质 AO 被洗平，画面既黑又糊（像蒙了一层灰塑料）。
2. **新播种/低更新次数 patch 的室外天空种子污染与室内突变**：
   - `patch_alloc.wgsl:175` 用室外无遮挡 `seed_irradiance(n)`（亮度 `~5000`）作为新 patch 的初始值，而室内收敛值仅 `~200`（相差 25 倍）；相机转动新分配 cell 时，前几帧会出现亮块闪烁。

### 根因 G5（调试视图失真）：视图 10 与视图 14 色阶未随物理光照量纲同步

1. **视图 10（`patch evaluated E(n)`，`gi_cell.wgsl:322-326`）**：
   - 注释写着「场地里 patch 的 E 大致在 4～100 之间，所以让 E ≈ 1.4 落到 0、E ≈ 128 落到 1」——这是早期未接入 `20000 lx` 真实大气太阳光时的旧量纲！
   - 现在 `E` 在室内也有 `150–1500`，室外达 `5000+`，导致 `(log2(E) - 0.5) / 7.0` 全屏恒等于 `1.0`（见 `6_view_evaluated.png` 整屏刺眼柠檬黄白），完全丧失诊断能力。
2. **视图 14（`screen_irradiance`，`patch_view.wgsl:185-188`）**：
   - 直接输出 `irr.rgb * EXPOSURE * 0.25`，既未过 ACES tonemap，也未调 `display_encode`（而 LDR 目标是 `R8G8B8A8_UNORM` 线性直存、swapchain 写出时才做一次 sRGB，但 `300 * 0.00016 * 0.25 = 0.012` 在线性域太小），导致整张图肉眼全黑（见 `5_view_screen.png`）。

---

## 2. 修复方案设计（四项核心改动 R1–R4）

### R1. 打通多跳能量链路：法线源统一 + Bounce Patch 心跳续命 + Bounce 空间滤波与 Firefly 放宽

1. **统一表面缓存的法线源口径，消除一跳→二跳查表桶错位（修复漏斗 ①）**：
   - 在 `estimation.wgsl:146-152` 的 `hit_radiance` 中，射线命中三角形时用三个顶点的世界坐标叉乘计算**几何面法线 `geom_normal = normalize(cross(p1 - p0, p2 - p0))`**（翻向入射侧），并用该几何面法线去调用 `cache_evaluate(world_pos, geom_normal, ...)` 查表与分配 bounce patch！
   - **依据**：屏幕端 `patch_alloc.wgsl`（`normal_source = 0`）是用深度差分重建的**几何切平面法线 `flat_normal`** 来决定 cell 方向桶的；射线端用三角形几何面法线 `geom_normal` 与屏幕 `flat_normal` 在同一平面上严格一致，彻底消除因法线贴图/顶点平滑法线偏折导致的跨桶 `bounce_misses`（实测可把 30% 的二跳 miss 转化为命中）。
   - 同时收紧 `gi_cell.wgsl:21` 的 `DEPTH_EDGE_RELATIVE`（从 `0.05` 收紧至 `0.015` 或结合邻域双边步进回退），防止斜视角或跨物体边缘算出歪斜的 `flat_normal`。
2. **刷新 Bounce Patch 心跳（修复漏斗 ② / 闭环 9.10 P1-B3）**：
   - 在 `ash_renderer/shaders/scene/gi/estimation.wgsl:112-122` 的 `cache_evaluate` 中，当 `patch_index != INVALID_PATCH` 命中缓存 patch 时，写入 `patch_statistics[patch_index].heartbeat = gi.frame.x & 0xFFFFu;`（或原子更新心跳），确保正在被一跳射线持续引用的 `rank = 1` 墙面/拱顶/地面 patch 不会每 240 帧被 `eviction.wgsl` 强行清空归零。
3. **允许 `rank = 1` 的成熟 Bounce Patch 参与空间滤波，并放宽首次亮带命中裁剪（修复漏斗 ③）**：
   - 在 `ash_renderer/shaders/scene/gi/spatial_filter.wgsl:56` 中，将门控从 `if (rank != 0u || stats.update_count < 1u)` 放宽为 `if (stats.update_count < 1u)`（移除 `rank != 0u` 的硬排斥，或在同 rank / 跨 rank 邻域间共享空间滤波），让 `rank = 1` 的 bounce patch 也能通过 3×3 空间滤波快速平滑每帧 2 条射线的高方差，使阳光亮带的二次反弹迅速铺开到相邻体素。
   - 在 `estimation.wgsl:301-306`（`clamp_outlier_radiance`）中，当 `stats.update_count < 8u`（预热收敛初期）时不启用 `mean + 4 * std_dev` 的苛刻裁剪，防止 patch 在前几帧刚采到地面阳光亮带时被当成 firefly 强行掐掉。

### R2. 合成端保留微观遮挡（SSAO + 材质 AO）与距离/覆盖混合

修改 `ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl:222-238`：
1. **将材质 `pixel.ao` 与屏幕空间微遮挡耦合进 SCGI 替换项**：
   - SCGI 的 `0.5 m` 体素已经包含了**宏观室内遮挡**（屋顶/走廊遮蔽），但不包含 `< 0.5 m` 的**微观缝隙遮挡**（`ssao` 与材质烘焙 `pixel.ao`）。
   - 若直接乘全量 `ao`，在暗部会双重遮挡；若完全不乘（现状），则微观凹凸与接触阴影全丢。
   - 改为：`let micro_ao = min(pixel.ao, mix(1.0, ao, 0.7));`（材质 `pixel.ao` 全量保留，屏幕空间 `ssao` 以 `0.7` 强度叠加微观接触阴影），令：
     ```wgsl
     let replacement = pixel.diffuseColor * Fd_Lambert() * irr.rgb * micro_ao;
     ```
   - 这样既保持了 SCGI 的宏观明暗分布，又完整恢复了石砖缝隙、柱头雕花、花盆底部的立体层次。

### R3. 修正室内新 Patch 种子过亮污染（自适应种子衰减）

修改 `ash_renderer/shaders/scene/gi/patch_alloc.wgsl:56-82` 与 `estimation.wgsl:480-505`：
- 新分配的 `rank = 0` patch 在 `update_count == 0` 时，若首帧估计的 `sky_frac < 0.25`（说明处于室内遮蔽区），在首帧写入时直接以首帧 8 条预热射线（`warmup = 4 × samples = 8`）的实测估计值为主导（降低室外 `seed_irradiance` 的历史残留权重），避免新暴露的室内体素先闪一下 `5000` 亮度的室外蓝天再慢慢暗下来。

### R4. 校准 GI 调试视图 10 / 视图 14 色阶与 `gi_estimate_probe` 诊断对账

1. **视图 10（`gi_cell.wgsl:322-326` `irradiance_color`）**：
   - 将输入先乘 `EXPOSURE`（`0.00016`）归约到曝光后显示量纲，或将对数映射区间从 `E ∈ [1.4, 128]` 平移到物理照度量纲 `E ∈ [16, 8192]`（`t = clamp((log2(max(e, 1e-3)) - 4.0) / 9.0, 0.0, 1.0)`），使 Sponza 室内的暗部（`E ≈ 50`）、受二次反弹照亮的拱廊（`E ≈ 300–800`）与阳光亮带附近（`E ≈ 2000–4000`）呈现清晰的分明层次，不再整屏饱和发白。
2. **视图 14（`patch_view.wgsl:185-188` `screen_irradiance`）**：
   - 对 `irr.rgb * EXPOSURE` 施加轻量 Reinhard / ACES 显示映射或合理的曝光增益后再输出，使视图 14 能够直观看到全屏 SCGI 辐照度与色渗分布，不再全屏死黑。

---

## 3. 任务拆解

| 子任务 | 目标文件 | 核心动作 |
| --- | --- | --- |
| **10.7.1 多跳能量链路与法线桶对齐** | `ash_renderer/shaders/scene/gi/estimation.wgsl`<br>`ash_renderer/shaders/scene/gi/spatial_filter.wgsl`<br>`ash_renderer/shaders/common/gi_cell.wgsl` | ① `hit_radiance` 用三角形几何面法线查 `cache_evaluate` 消除跨桶 miss；② `cache_evaluate` 命中时刷新 `patch_statistics[patch_index].heartbeat`（闭环 9.10 P1-B3）；③ `spatial_filter.wgsl` 放行 `rank == 1` patch 参与空间滤波，并放宽预热期 outlier 裁剪；④ 收紧 `flat_normal` 深度不连续门限 `DEPTH_EDGE_RELATIVE` 防跨边缘法线歪斜。 |
| **10.7.2 合成端微观 AO 恢复与室内种子抑制** | `ash_renderer/shaders/scene/gbuffer/gbuffer_composite.wgsl`<br>`ash_renderer/shaders/scene/gi/patch_alloc.wgsl` | ① `replacement` 补乘 `micro_ao = min(pixel.ao, mix(1.0, ao, 0.7))` 恢复材质 AO 与接触阴影层次；② 抑制室内新 patch 的室外天空种子过亮残留。 |
| **10.7.3 调试视图色阶校准与 Sponza 视觉/定量验收** | `ash_renderer/shaders/common/gi_cell.wgsl`<br>`ash_renderer/shaders/scene/gi/patch_view.wgsl` | ① 校准视图 10（`irradiance_color`）与视图 14（`screen_irradiance`）色阶到物理照度量纲；② 运行 Sponza 多跳开/关、SCGI vs IBL、视图 10/14 截图与 BRP 读数验收，并回归 `gi_test` / `gi_estimation_test` / `gi_gather_test`。 |

---

## 4. 判定线（全部实测通过才算 10.7 收官）

| # | 判定线 | 阈值 / 判据 | 验证方式 |
| --- | --- | --- | --- |
| 1 | **多跳二次反弹有效增益** | Sponza 默认走廊机位下，开启 `multi_bounce` 相比关闭 `multi_bounce`，`scgi_stats.l0_covered_mean` 提升 **≥ +25%**（修复前仅 `+1.1%`），背光拱廊与狮子墙明显被地面阳光亮带的暖色二次反弹照亮 | BRP `gi_set` 切换 `multi_bounce` + `scgi_stats` 读数对比 |
| 2 | **二跳缓存命中率提升与心跳存活** | `gi_stats.estimation` 中 `bounce_hits / (bounce_hits + bounce_misses)` 命中率 **≥ 85%**（修复前约 `78%` 且随 240 帧周期抖动）；静止 300 帧期间 `rank = 1` patch 不发生周期性集体淘汰清零 | BRP `gi_stats` 连续采样 300 帧 |
| 3 | **暗部层次与微观 AO 恢复** | 固定手动曝光下，Sponza 全屏中位亮度 `p50` 较修复前（`0.0190`）提升 **≥ +50%**，且石砖缝隙、柱础、花盆底部保留清晰的 SSAO / 材质 AO 接触阴影层次 | `frame_dump` 截图定量统计 + 视觉读图 |
| 4 | **法线桶一致性** | 地面、后墙、立柱中心平坦区域的 `flat_normal` 与表面几何法线夹角余弦 `dot ≥ 0.95`，不再在物体边缘产生大面积歪斜桶污染 | BRP `gi_estimate_probe` 抽样核对 |
| 5 | **调试视图 10 / 14 可读** | 视图 10（patch 辐照度）与视图 14（屏幕辐照度）在 Sponza 默认光照下均呈现清晰的明暗与色渗梯度，无整屏死黑或整屏纯白过曝 | `gi_set: {"view": 10}` / `{"view": 14}` 截图读图 |
| 6 | **自动化回归与零验证错误** | `cargo test -p ash_renderer --lib` 全绿，`gi_test` / `gi_estimation_test` / `gi_gather_test` 核心不变量不退化，运行期零 Vulkan validation / VUID 错误 | `cargo test` + 集成测试脚本 |
