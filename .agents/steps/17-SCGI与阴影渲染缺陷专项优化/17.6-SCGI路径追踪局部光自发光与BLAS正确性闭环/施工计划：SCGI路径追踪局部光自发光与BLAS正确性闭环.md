# 施工计划：SCGI 路径追踪局部光自发光与 BLAS 正确性闭环

本计划全面根治对照 Unity 6000.7.0f1 审计出的路径追踪核心正确性缺陷——依次打通 LOD 0 BLAS 与对象表索引同源、每帧可见面刷新 `patch_geometry` 与 2D 随机洗牌、局部点/聚光重连接自遮挡归零修复与 RIS 蓄水池重采样、单面背面无效样本剔除与毫米级射线偏移、Gautron 位置准周期体素微扰、多跳防粗级联穿墙、以及自发光 `<0.5m` MIS 黑洞修复与命中材质优化；本段不新增渲染通道、不扩容 `EmissiveTriangle` 步长，不调整高档位体素分辨率与动态门控（归 `17.7`），不改诊断探针（归 `17.8`）。

> 状态：**⬜ 待开工（2026-12-27 已立案）** ｜ 所属步骤：[步骤 17 README](../README.md) ｜ 段入口：[17.6 README](README.md) ｜ 五段总纲：[SCGI 对照 Unity URP 深度优化五段拆解](../施工计划：SCGI对照Unity-URP深度优化五段拆解.md)

---

## 一、当前现状核实（2026-12-27 源码实查）

1. **BLAS 最粗 LOD 与 `ObjectRecord` LOD 0 跨网格错读（属实）**：`LodGroups::blas_asset_id`（出处：`ash_scene/src/mechanism/assets/lod_groups.rs:150-161`）倒序取最粗已驻留档（LOD 3），而默认 `floor_anchor = false` 下 `row_scan.rs:188, 342-377` 把 LOD 0 的索引/顶点区间写入 `objects[slot]`，导致 `raytracing.wgsl:77-133` 用 LOD 3 的 `primitive` 去读 LOD 0 缓冲。
2. **满 8 帧锁死 `patch_geometry` 且 1D 扫描线移位 + 历史种子失准（属实）**：`patch_alloc.wgsl:245-272` 在 `update_count >= 8` 后拒更新几何锚点却持续刷 `heartbeat` 与 `rank = 0`；`:194-196` 仅 1D 扫描线移位；`:115-119, 297` 读出 `prev_guide_pos.xyz` 却改用 5% NDC 深度差，且初始 `update_count = 3` 丧失预热资格反把 2 根裸射线以 40% 权重冲进新槽。
3. **局部点/聚光重连接自遮挡归零 + 128 固定丢灯 + 缺 RIS（属实）**：`estimation.wgsl:290-302` 用未偏移 `position` 算 `to_hit`/`dist` 却从抬升最高 `6cm` 的 `origin` 射 `tmax = dist - 0.02` 遮挡射线，导致 Cascade 1+ 及 `>13.3m` 全部局部光反弹 100% 撞目标面归零，且遮挡射线排在 `cos_bounce`/`window` 之前；`light_sampling.wgsl:37-59` 固定 128 条（`>128` 丢灯、取模偏置、无灯内 QMC 分层）且估计端盲抽 1 条无 RIS。
4. **缺背面剔除、射线偏置大 25~120×、体素法线偏置大 10×、多跳粗级联穿墙（属实）**：`estimation.wgsl:178-186` 无视 `hit.front_face` 与 `MATERIAL_FLAG_DOUBLE_SIDED` 翻正着色计入分母，迫使 `ray_offset` 抬至 `1.25~6.0cm` 穿薄墙；`cell.wgsl:108-110` 沿法线平推 `0.1·voxel`（Unity 位置准周期波 `±0.01·voxel` 的 10 倍）；`estimation.wgsl:122-166` 细级联未命中循环回退至 4m~16m 粗体素，把室外 10 万 lx 阳光倒灌进室内，同时细级 `update_count == 0` 新槽又阻断合法粗级回退致 1 帧闪黑。
5. **自发光 `<0.5m` 能量黑洞 95.8% 与命中材质缺陷（属实）**：`estimation.wgsl:56, 257-260, 385-387` 把 `EMISSIVE_MIN_DIST_SQ = 0.25` 写进 `pdf_nee`；`emissive_build:76-106` 4 点均色不采重心 UV、逐通道 `min(..., 30000)` 褪色变白、`abs(dot)` 背面透墙；命中材质 `<2m` 采 `mip = 0`（出处：`estimation.wgsl:188`）、缺 `0.97` 反照率上限、二跳太阳缺 `dot(face_normal, L) > 0`、`environment_radiance` 采 GGX `mip 1`（出处：`estimation.wgsl:94`）。

---

## 二、分任务施工方案（1:1 对应独立提交）

### `17.6.1` 修复 BLAS 选档与 `ObjectRecord` 几何索引跨 LOD 错读

1. 修改 `LodGroups::blas_asset_id`（`lod_groups.rs:150-161`）与 `driver/upload/blas.rs`、`driver/drawlist/blas_addresses.rs`：优先选择最细已驻留变体（LOD 0，仅当 `floor_anchor` 淘汰 LOD 0 时回退首个已驻留档），并确保写入 `objects[slot]`（或光追几何视图）的 `(first_index, index_count, vertex_base)` 与 TLAS 绑定的 `blas_asset_id` 100% 同源。
2. 补齐跨 LOD 组（`floor_anchor = false / true` 双模式）单元测试与 `spawn_lod` 实机光追校验。

### `17.6.2` 恢复已有 Patch 每帧可见面刷新、2D 随机洗牌与历史种子切平面校验

1. 修改 `patch_alloc.wgsl:194-196`：将 1D 扫描线移位替换为对齐 Unity `RandomPermute` 的无死循环 2D 随机双射置换，打散同 workgroup `cell_marks` 竞争并消除满池水平条带空洞。
2. 修改 `patch_alloc.wgsl:245-272`：在 `existing != INVALID_PATCH` 分支借已有同帧纪元锁 `atomicExchange(&cell_marks[cell], epoch) != epoch`，每帧将 `patch_geometry[existing]` 刷新为当帧随机获胜可见像素 `(p, n)`（若沿法线跨层位移 `> 0.2 * voxel` 则顺带将 `update_count` 回退至 `min(update_count, 4u)` 加速动态重收敛）。
3. 修改 `patch_alloc.wgsl:102-155, 297`：直接利用已读出的 `prev_guide_pos.xyz` 执行世界空间对称切平面距离校验（`plane_dist <= 0.5 * voxel && dist <= 2.0 * voxel`），并将命中历史种子的初始 `update_count` 提高至 `min(12u, update_max / 2)` 消除移镜新槽首帧 40% 噪点翻腾。

### `17.6.3` 修复局部点/聚光重连接自遮挡归零并补齐多灯分层与 RIS 重采样

1. 修改 `estimation.wgsl:290-333`：重连接方向与距离统一以 `origin` 为起点（`to_hit = record.hit_pos.xyz - origin`），将 `cos_n`、`cos_bounce`、`window` 与距离剔除全部提到遮挡射线之前，最后再以 `tmax = reconnection_distance * 0.999 - 0.002`（或核对命中三角形）发射 1 条遮挡射线。
2. 修改 `light_sampling.wgsl` 与 `settings.rs` / `table_schema.rs`：使 `GI_PARAM_RANGES.light_samples` 与缓冲容量一致，按帧旋转消除 `>128` 丢灯与取模亮度偏置，同灯内各条样本共享灯种与连续下标实现 QMC 球面/锥面分层。
3. 在 `estimation.wgsl` 补齐轻量级 `M = 4`（High/Ultra `M = 8`）纯算术 **RIS 蓄水池重采样**（零额外射线，仅对最终胜出的 1 个高贡献 VPL 发射重连接遮挡射线并乘无偏权重）。

### `17.6.4` 补齐背面无效样本剔除、毫米级射线偏移、Gautron 位置微扰与多跳防穿墙

1. 在 `estimation.wgsl` 与 `light_sampling.wgsl` 接入 `valid_face = hit.front_face || ((material.flags & MATERIAL_FLAG_DOUBLE_SIDED) != 0u)`：半球命中 `!valid_face` 时判无效样本不计入 `valid_samples` 分母（全无效保历史），`light_sampling` 命中背面记 `info.y = 0`。
2. 收窄 `gi_ray_origin_offset` 至 `max(0.001, voxel_min * 0.002 + cam_dist * 0.0005)`（上限 `0.01m`）、`ray_tmin` 降至 `0.0005`；将 `cell.wgsl::voxel_warp_position` 与 `volume.rs` 镜像同步升级为 Unity 同款仅依赖位置的 Gautron 准周期正弦波（`±0.01 * voxel`）。
3. 收紧 `estimation.wgsl::cache_evaluate` 粗级联回退：仅允许交界窄带或经候选粗 Patch 真实位置 `plane_dist <= 0.5 * fine_voxel && dist <= 1.5 * fine_voxel` 校验的同墙邻近粗槽回退，同时允许细级 `update_count == 0` 新槽过渡读取合法近邻粗槽防 1 帧闪黑。

### `17.6.5` 修复自发光 `<0.5m` 黑洞与命中材质采样，完成三场景全量验收

1. 修改 `estimation.wgsl` 与 `emissive_build.wgsl`：`pdf_nee` 与 NEE 几何项改用真实未钳制 `d²`（仅 `1e-6`/`1e-4` 防除零），单样本乘完 MIS 后统一走保色 `gi_clamp_radiance`；`emissive_build:106` 与 `estimation.wgsl:245` 改为保色削顶；在 `EmissiveTriangle` 已有 `e1.w`/`e2.w` 预留位打包 `(object_slot, (tri_idx << 1) | double_sided)`，实现单面剔背发光与贴图自发光精确重心 UV 采样，三角形采点改用 `secondary.xy` + 无 `sqrt` 低畸变映射。
2. 补齐命中材质细节：漫反射贴图 Mip 改为 `clamp(2.0 + log2(max(hit.t, 0.25)), 1.5, 6.0)`（`raytracing_alpha` 改为 `0..2` 防细铁丝网糊穿）；`diffuse_albedo` 钳顶 `0.97`；二跳太阳光加 `dot(face_normal, light_dir) > 0.0`；`environment_radiance` 改采纯净 `env_cube` Mip `0.0`；`instant_sun_share` 分母计入局部光与自发光亮度。
3. 在 Zero Day（灯带 `<0.5m` 近场辉光 + 多点光中远景反弹）、Sponza（薄墙暗角 + LOD 测试体）与 Emerald Square 跑完实机截图与全仓回归验收。

---

## 三、验收标准草案（判定线）

1. **多点光与灯带近场完全点亮**：Zero Day 及合成多灯测试中，Cascade 1+ 与 `>13.3m` 局部光反弹全部生效且 RIS 后方差大幅下降；灯带/发光体 `0.1~0.5m` 近场恢复连续自然辉光，高亮彩色自发光不褪色变白，单面灯板背面不穿墙漏光。
2. **零 LOD 错读、零死黑格与零薄墙穿光**：`spawn_lod` 在 `floor_anchor = false / true` 双模式下光追几何与材质完全正确；薄墙与闭合柱根无孤立死黑格且无室外 10 万 lx 阳光借粗体素倒灌室内。
3. **工程底线全绿**：0 新增 Pass、0 `EmissiveTriangle` 步长扩容；全仓 11 包单测、0 告警、116 BRP 与三场景 Debug 0 ERROR 验收全绿。

---

## 四、边界（本段明确不做）

- 不改 High/Ultra `res` 分辨率、`rotation_stride`、R2 轮转逻辑、动态门控或 `Defrag`（归 `17.7`）。
- 不改 `Frozen` 态探针与调试视图（归 `17.8`），不新增离线灯贴图烘焙，不改 Bevy 上游源码。
