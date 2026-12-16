# GPU LOD 流程：从多档模型注册到按档组装绘制命令

步骤 6.2 在渲染管线里打通了一条完整的新数据流：注册多档模型 → 把各档网格传进显存网格池 → 把每个槽的各档区间写进变体表 → GPU 按屏幕大小选档 → 命令组装按档改写绘制参数。本文按时间先后顺序带你走一遍这条链路；原理推导看[原理篇](GPULOD原理：投屏选档、迟滞与按档引脚.md)，压测验收见[施工记录](6.2.1-6.2.6-GPULOD施工记录：场景脚本化、LOD变体表与选档联动.md)。

**核心判断：通过把多档模型的显存区间写进变体表 `b7`、让 GPU 把选档结果写进档位环 `b8`，命令组装就能在不改动图形着色器的前提下，按物体远近自动切换不同精细度的三角形网格。**

## 一、核心文件与职责分工

6.2 最初将 LOD 登记与测试生成放在 `lod_registry.rs`，把选档管线与配置放在 `visibility/lod.rs`；后续代码整理将它们拆分为更清晰的职责模块。当前仓库中对应的真实文件如下：

| 文件 | 职责 |
| --- | --- |
| [scene/mechanism/assets/lod_groups.rs](../../../../../ash_renderer/src/scene/mechanism/assets/lod_groups.rs) | `LodGroups` 注册表：维护“基准网格 → 各档简化网格句柄”的正向和反向查询，供上传检查、表写入和统计共用 |
| [scene/mechanism/generation/lod_ladder.rs](../../../../../ash_renderer/src/scene/mechanism/generation/lod_ladder.rs) | `spawn_lod_ladder`：生成 4 档测试球体（细分级别 4/3/2/1，约 1280/320/80/20 个三角形）并注册进 `LodGroups` |
| [render/passes/visibility/passes/lod.rs](../../../../../ash_renderer/src/render/passes/visibility/passes/lod.rs) | `LodPass`：GPU 选档计算管线与 96 字节推送常量打包 |
| [render/passes/visibility/config/lod.rs](../../../../../ash_renderer/src/render/passes/visibility/config/lod.rs) | `LodSettings` / `LodDiagnostics` 与 CPU 侧同款选档、迟滞纯函数 |
| [shaders/gpu_driven/lod_select.wgsl](../../../../../ash_renderer/shaders/gpu_driven/lod_select.wgsl) | 选档计算着色器：8 角点投屏 → 对数分档 + 单向迟滞 → 写入 `b8` |
| [remote/features/lod.rs](../../../../../ash_renderer/src/remote/features/lod.rs) | BRP 远程调试接口：`lod_census`（逐实例核对）、`lod_set_enabled`、`lod_set_params` |

配套改动的既有模块包括：

- **实例表与登记表**：[instance_table.rs](../../../../../ash_renderer/src/render/resident/tables/instance_table.rs) 新增变体表环 `b7` 与档位环 `b8`；[instance_ledger.rs](../../../../../ash_renderer/src/scene/mechanism/assets/instance_ledger.rs) 新增两套双帧槽 LOD 更新标记集。
- **上传与绘制列表**：[driver/upload/](../../../../../ash_renderer/src/driver/upload/mod.rs) 负责检查并上传同组缺失档位、换槽时标记 LOD 更新，以及档位晚到时反向通知引用行刷新；[driver/drawlist/instance_rings.rs](../../../../../ash_renderer/src/driver/drawlist/instance_rings.rs) 负责把各档显存区间写入 `b7`。
- **命令组装与帧循环**：[build_indirect.wgsl](../../../../../ash_renderer/shaders/gpu_driven/build_indirect.wgsl) 调用 `pick_lod_entry` 按档取绘制参数；[visibility.rs](../../../../../ash_renderer/src/driver/render_loop/prepare/visibility.rs) 与 [record_frame.rs](../../../../../ash_renderer/src/render/frame/record_frame.rs) 负责调度和录制选档阶段；[tools/scene_lod.py](../../../../../tools/scene_lod.py) 提供可重复执行的 LOD 测试场景脚本。

## 二、一帧之内：从生成实体到按档画出来

1. **生成并登记多档测试体（BRP `spawn_lod`）**
   远程命令解析参数后调用 `spawn_lod_ladder`：最精细的 0 档直接走基础形状生成（命中缓存则共享网格和材质句柄）；1 到 3 档先查变体缓存，没命中就按 `ico(3 / 2 / 1)` 生成简化球体放入 `Assets<Mesh>`；最后把四档句柄注册进 `LodGroups`（同时建立正向映射 `by_base` 和反向查询 `level_to_base`）。带 `Mesh3d` 的新实体会自动进入实例登记表。
2. **同帧扫描与上传（`flush_uploads`，位于 `Last` 阶段，先于帧渲染）**
   上传流程扫描需要更新的行时，如果该行的基准网格在 `LodGroups` 里，就会把同组里还没进显存的变体档也一并放进本批上传任务（去重处理；个别档位失败就跳过，让它在表里留 0 做保底回退）。网格上传完成后，写入对象记录并把对应的两个帧槽都标记为需要更新 LOD 表。如果某个档位晚几帧才到货，上传提交成功后会通过 `base_of` 反向找出所有引用该基准网格的实体行，重新标记它们的 LOD 表待刷新。
3. **帧循环写入变体表与准备选档（等待帧槽栅栏完成后）**
   - **刷新变体表 `b7`**：消费本帧槽对应的 LOD 更新标记——0 档填基准网格在网格池里的区间参数，1 到 3 档填各变体档的区间参数（还没进显存的档填 0 作为哨兵），总共 48 字节直接写到 `b7` 里对应实例槽的位置；同时把同一槽位的 `b8` 复位为 0，清空旧迟滞状态。
   - **准备选档计算**：如果 LOD 开启且场上存在实例（`bound > 0`），就打包 96 字节推送常量（视图投影矩阵、屏幕尺寸、槽位上界、像素阈值、迟滞系数）交给录制阶段；如果 LOD 关闭，则不派发选档计算，直接把 `b8` 里有效槽位清零（全部退回最精细的 0 档）。同时读取 `b8` 统计当前场上各档分布供诊断面板查看。
4. **命令录制与绘制（计算三连 + 一次间接绘制）**
   GPU 顺序执行：**视锥剔除 → 遮挡测试 → LOD 选档**（读对象表、模型矩阵和 `b8` 里的两帧前旧档位，把新档位写回 `b8`，再插计算写到读屏障）→ **命令组装**（读在场列表、可见标记、对象表、`b7` 变体表和 `b8` 档位，挑出实际可用的绘制区间参数写进命令缓冲区）→ **一次间接绘制**（`cmd_draw_indexed_indirect`）。顶点和片元着色器全程零改动，因为切换档位只是换了要画的索引和顶点区间，实例槽号 `firstInstance` 保持不变。

## 三、各种边界与稳态下的表现

- **没有注册多档的普通实体**：`b7` 全为 0，命令组装里的 `pick_lod_entry` 自动回退到对象表里的基准网格区间，表现与步骤 5.3 完全一致。
- **某一档还没传进显存**：该档在 `b7` 里是 0（哨兵），命令组装会自动往更精细的低编号档回退，绝不访问非法显存区间。
- **极端防御（所有区间全为 0）**：理论上已入场的可绘行不会发生，但着色器仍会防御性地把 `instanceCount` 置 0，确保不画也不崩溃。
- **关闭 LOD**：`b8` 全部清 0，所有物体画最精细的 0 档，方便做干净的 A/B 对比。
- **静态稳态场景**：一旦所有档位都上传完毕，LOD 更新标记集保持为空，CPU 不再反复重写 `b7`；GPU 侧选档计算每帧照常根据相机重算，零增量维护负担。

## 四、选档与迟滞的核心公式速查

读 [lod_select.wgsl](../../../../../ash_renderer/shaders/gpu_driven/lod_select.wgsl) 前记住下面三条规则即可：

- **自然档位**：把 AABB 8 角点投影到屏幕并裁剪进屏内，取最大边长 $s$，算出 $\text{raw} = \lfloor \log_2(\text{threshold} / s) \rfloor$。完全离屏时 $s = 0$ 落到最粗档；任意角点 `clip.w <= 0`（在相机背后）则保守判为最细的 0 档。
- **迟滞防抖**：靠近变细（`raw < prev`）立刻切；远离变粗（`raw > prev`）每帧最多降一档（`next = prev + 1`），且必须满足 $s \le \text{boundary}(\text{next}) \times (1 - h)$ 才降档。`prev` 读自两帧前同一帧槽的 `b8`。
- **默认参数**：`threshold = 256px`、`hysteresis = 0.25`，可在运行时通过 BRP 或界面面板实时调节，每帧随 96 字节推送常量送进着色器。

## 五、6.2 阶段的改动概要与关键取舍

6.2 初版实现共涉及 18 个跟踪文件（约 +564 / −54 行）及 5 个新核心文件，整体改动分布如下：

```text
shaders/gpu_driven/build_indirect.wgsl   | 按档查变体表与哨兵回退
render/resident/tables/instance_table.rs | 新增 b7 变体表环与 b8 档位环
shaders/gpu_driven/lod_select.wgsl       | 新增 GPU 选档与迟滞计算着色器（110 行）
visibility/passes/lod.rs & config/lod.rs | 新增 LodPass 管线、参数校验与 CPU 参照纯函数（原 visibility/lod.rs 379 行）
remote/features/lod.rs                   | 新增 BRP 查询与调节三接口（228 行）
assets/lod_groups.rs & generation/lod_ladder.rs | 新增 LOD 组注册与四档球体生成（原 lod_registry.rs 203 行）
driver/ & overlay/ & tools/scene_lod.py  | 帧循环接线、调试面板行与压测场景脚本
```

落地过程中的三个取舍值得留意：第一，档位走独立的 `b8` 环，不和视锥标记位挤在同一个整数里，这样开关和统计都很干净；第二，`b7` 变体表放在 CPU 可见的双缓冲增量环里，而不是只写一次的纯显存缓冲，方便档位网格晚到时增量刷新，而且 CPU 侧统计几乎零开销；第三，选档计算每帧直接按当前相机重算，不像遮挡测试那样需要跨帧失效回退逻辑。
