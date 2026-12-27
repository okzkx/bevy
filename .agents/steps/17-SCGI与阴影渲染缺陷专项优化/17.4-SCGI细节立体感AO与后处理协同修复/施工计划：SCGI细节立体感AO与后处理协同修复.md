# 施工计划：SCGI 细节立体感 AO 与后处理协同修复

本计划在**零新增渲染通道、零新增纹理、零管线布局变动**的前提下，集中修复对照 Unity URP 审计出的第一批“改动最小、画质跃迁最大”的核心公式与后处理协同缺陷——恢复亚体素材质 AO 与接触阴影、纠偏 L1 球谐双重余弦失真并统一全仓球谐口径、升级高斯平方双边权重与紧凑防振铃去噪、切断多跳空间糊化，以及止住自动白平衡室内洗灰和双槽自动曝光闪烁，为 `17.5`～`17.8` 建立可信的亮度、色渗与微细节基线；本段不改动平面法线与屏幕查表架构（归 `17.5`）、不改动路径追踪/局部光/自发光/BLAS（归 `17.6`）、不改高档位体素精度或动态门控（归 `17.7`）。

> 状态：**⬜ 待开工（2026-12-27 已立案）** ｜ 所属步骤：[步骤 17 README](../README.md) ｜ 段入口：[17.4 README](README.md) ｜ 五段总纲：[SCGI 对照 Unity URP 深度优化五段拆解](../施工计划：SCGI对照Unity-URP深度优化五段拆解.md)

---

## 一、当前现状核实（2026-12-27 源码实查）

1. **材质 AO 与 SSAO 被稀释 65%（属实）**：延迟合成写死 `micro_ao = mix(1.0, min(occlusion, ao), 0.35)`（出处：`ash_renderer/shaders/scene/lighting/gbuffer_composite.wgsl:166`），高光局部 AO 同样被 `mix(..., 0.6)` 稀释（出处：`ash_renderer/shaders/common/lighting/ibl.wgsl:185`）；同时 SSAO 带有 `max(ao, 0.2)` 硬底并在 `ndv < 0.30`（平视地板 `<17°`）提前淡出（出处：`ash_renderer/shaders/scene/ssao/ssao.wgsl:148-151`）。结果体素解析不到的砖缝、雕花与桌脚接地缝一开 SCGI 就抬亮到 65%～72%。
2. **L1 SH 双重余弦预乘与四方口径分裂（属实）**：`sampling.wgsl:13-14, 130-142` 以 `GI_COS_SH_WEIGHT = 0.6` 将平面法线余弦预乘进 L0/L1，掠射反弹每跳丢 37%～40% 能量、法线贴图在掠射间接光下对比度比 Unity 弱 3.1～8.3 倍，且压缩编码仍按 `[-2, 2]`（出处：`compression.wgsl:9`）白废一半 `RGBA8` 精度并因 `0.5` 量化 `128/255` 在时域循环漂移；`lookup_eval` 未裁负（出处：`lookup.wgsl:84-89`）；`sampling.wgsl:23` 哈希常数少打一位 `A` 写成 `0x21F0AADu`；`patch_alloc` 种子截断 `sh_coeffs[0..3]` 虚高 67%（出处：`patch_alloc.wgsl:78-84`）。
3. **一次指数双边权 + 大步长三重糊化 + 多跳回读 `b14`（属实）**：`compression.wgsl:38-45` 用一次指数 `exp(-|d|/s)` 且 `denoise.wgsl:50`/`upsample.wgsl:91` 设 `1cm` 地板，平行深度断层漏光高出 Unity 高斯平方 25.5 倍以上；屏幕去噪步长为 `[1, 2, 4, 8]` 且中档跑 3 遍（面积为 Unity 中档 `{1, 2}` 的 5.3 倍，出处：`screen_chain.rs:17`、`quality.rs:55`）；`screen_temporal.wgsl` 稳态 `alpha = 0.10` + `3.0σ` 宽盒 + `l1_scale <= 1.0` 造成 1/4 屏递归涂抹；`estimation.wgsl:154-155` 把空间滤波结果 `filtered_irradiance0` 回灌进多跳。
4. **AutoWB 室内洗灰与双槽自动曝光闪烁/半速（属实）**：`AutoWbState::update` 每帧强置 `scope.enabled = true` 且白天室内不乘 `outdoor_factor`（出处：`post/config/auto_wb.rs:146-158`），在 ACES 后伽马域（出处：`present_tonemap.wgsl:53-54`）施加最高 ±30% 反向增益洗灰 SCGI 暖色反弹；`ExposureTargets.states` 按双帧槽各自独立演进却喂单帧 `dt`（出处：`post/resources/exposure_buffers.rs:108-115`、`driver/render_loop/prepare/post.rs:36`），暗适应慢至 8.6 秒并偶发 30Hz 闪烁，且热切场景不复位 `auto_frame_scene` 改过的 `ExposureSettings.key`（出处：`ash_scene/src/content/camera.rs:227-233`）。

---

## 二、分任务施工方案（1:1 对应独立提交）

### `17.4.1` 恢复合成端材质 AO 与近场 SSAO 压实度

1. 修改 `gbuffer_composite.wgsl:166`：拆开烘焙材质微腔体 `occlusion`（100% 保留）与屏幕近场 `ao`（默认按高权重 `0.85~1.0` 乘入，去掉 `0.65` 硬抬地板），同步在 `ibl.wgsl:185` 恢复 `ao_local = min(occlusion, ssao)`。
2. 修改 `ssao.wgsl:148-151`：将掠射淡出区间由 `smoothstep(0.05, 0.30, ndv)` 收紧至 `smoothstep(0.02, 0.12, ndv)`，并把采样步距改为二次加密分布以强化 10 厘米以内的墙根与家具接地接触阴影（施工时实测确认暗角压实而不发黑死块）。

### `17.4.2` 统一 L1 球谐为均匀半球 Ramamoorthi 口径并修正压缩与哈希

1. 修改 `sampling.wgsl` 与 `estimation.wgsl`：主半球路改用均匀半球采样（`pdf = 1 / TWO_PI`，零地平线 `1/cos` 爆炸）配标准 Ramamoorthi 卷积投影（`l0 += L * 0.5π`、`l1 += L * π·dir`）；NEE 路同步改用 `0.25 / 0.50` 系数且 MIS 的 `pdf_hemi` 改为 `1 / TWO_PI`；修正 `sampling.wgsl:23` 哈希常数为 `0x21F0AAADu`。
2. 统一全仓球谐口径与编码精度：`patch_alloc.wgsl:78-84` 的新格种子统一读取同口径 `probe_buckets`（去除截断 `sh_coeffs[0..3]` 虚高 67% 分支），`global_probe.wgsl` 同步对齐 64 样本归约采 `mip 2.0` 防太阳移动闪跳；`compression.wgsl` 零点改为精确可表示码点 `128.0 / 255.0` 消除 IIR 漂移，`lookup.wgsl::lookup_eval` 补齐 `max(..., vec3f(0.0))` 裁负（同步评估 `scgi_evaluate` 接入 Geomerics 非线性 L1 求值防负瓣）。

### `17.4.3` 升级高斯平方双边权、收紧屏幕去噪与时域，并切断多跳回读 `b14`

1. 修改 `compression.wgsl:38-45`、`denoise.wgsl:50`、`upsample.wgsl:91`：平面距离双边权改为 Unity 同款高斯平方 `exp(-0.6931472 * d_norm²)`，距相机尺度地板由 `0.01`（1cm）下调至 `1e-4`（0.1mm 仅防除零）。
2. 修改 `screen_chain.rs:17`、`quality.rs:55, 83`、`denoise.wgsl:60`、`screen_temporal.wgsl:186-189`、`gate.rs:409`：`DENOISE_STEPS` 改为防振铃序列 `[1, 2, 2, 3]`、高斯核收紧 `[1.0, 0.5, 0.25]`、中档默认 `2` 遍（极高 `3` 遍）；`screen_temporal` 稳态 `alpha` 提至 `0.25~0.30`、方差盒收紧至 `1.5σ`、`l1_scale` 放宽至 `<= 2.0` 并按 `GI_PRE_EXPOSURE` 对齐暗部门槛。
3. 修改 `estimation.wgsl:154-155` 与 `scheduler.rs:415`：彻底切断多跳自查询读取空间滤波缓冲 `filtered_irradiance0`（`b14`），恒读未空间滤波的乒乓主缓冲 `b3/b4`。

### `17.4.4` 修复自动白平衡室内洗灰与双槽自动曝光闪烁

1. 修改 `auto_wb.rs`、`post_gpu.rs` 与 `present_tonemap.wgsl:50-56`：AutoWB 改走内部 8Hz 节流测光不再覆写用户 `ColorScopeSettings.enabled`；引入 `outdoor_factor` 门控并收敛室内默认修正强度，避免抵消 SCGI 暖色反弹；将 `wb_gain` 从 ACES 后的 sRGB 伽马域移至色调映射前线性域执行。
2. 修改 `exposure_buffers.rs`、`exposure.wgsl`、`camera.rs` 与 `scene_stage.rs`：将 `ExposureTargets.states` 合并为单份跨帧共享显存状态（配双槽只读镜像供 BRP 零阻塞读），彻底消除 30Hz 奇偶闪烁与半速适应；`cs_adapt` 剔除最高 5%/最低 10% 极端块防亮窗压黑；切场景卸载/加载时分离用户手动覆盖并复位自动预设 `ExposureSettings.key`。

### `17.4.5` 三场景 A/B 视觉对照与全量回归验收

1. 在 Sponza（砖墙/雕花/红蓝帷幔/拱廊）、Zero Day（暗室灯板与地面接触影）、Emerald Square（街区阴影与柱墙断层）执行改造前后同机位 `PrintWindow` 截屏与 BRP 数值对照。
2. 运行全仓 11 自研包 `cargo test`、`cargo clippy --all-targets --no-deps -- -D warnings`、架构守卫与 116 BRP 接口核验。

---

## 三、验收标准草案（判定线）

1. **细节立体感与色渗肉眼显著跃迁**：Sponza 砖缝/石雕与帷幔暖色反弹、Zero Day 设备接地影、Emerald 墙角与栏杆在同机位 A/B 对比中明显更立体、压实、通透，不再发灰发飘。
2. **平行断层止漏、去涂抹与曝光稳态**：前景柱子与后方平行墙面之间无宽晕染边；连续 120 帧自动曝光无 30Hz 奇偶抖动、室内暗适应平滑且跨场景热切无过曝/欠曝漂移；`color_scope_set {"enabled": false}` 保持关闭不被后台改回。
3. **零管线破坏与工程全绿**：0 新增 RenderPass、0 新增纹理绑定；全仓 11 包单测、0 告警、116 BRP 接口与 Debug 0 ERROR 实机验收全绿。

---

## 四、边界（本段明确不做）

- 不新增 `FlatNormalResolution` 通道，不改造 `screen_gather` 与 `upsample` 子像素/LDS 结构（归 `17.5`）。
- 不改 BLAS 选档、局部光重连接/RIS、自发光 NEE/MIS 与 `patch_alloc` 几何刷新（归 `17.6`）。
- 不改 High/Ultra `res` 档位、`rotation_stride`、动态门控或 `Defrag`（归 `17.7`），不改 Bevy 上游源码。
