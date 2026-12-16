# DrawList 组装流程导读：从实例记录到 GPU 绘制列表的增量维护

这篇导读梳理 7.9 引入的核心性能优化——在场景实例记录表（`InstanceLedger`）内部挂上一套增量组装缓存（`AssemblyCache`）。沿着一条物体记录的完整生命周期，你可以看清它从刚创建进场景、到进入 GPU 间接绘制命令列表、再到被淘汰或销毁的每一个关键触发点。压测数据与对照验证见[施工记录](7.9.1-7.9.4-DrawList组装与双环增量施工记录：账本侧组装缓存、全静闸门与对照模式.md)。

**以前 `drawlist::assemble` 每帧都要把实例表里的所有物体重新遍历筛选一遍（在 `zero_day` 的 7159 行上每帧就要花 7.4 ms）；7.9 把这份筛选结果直接放进实例表里按行增量维护——物体状态没变的帧零遍历、零数组重建，只有状态真正发生变化的物体才会重新评估。**

## 一、核心数据结构与读写分工

| 数据结构 | 所在位置 | 存什么 | 谁来写 | 谁来读 |
|---|---|---|---|---|
| `InstanceLedger` 行表 | `scene/mechanism/assets/ledger.rs` | 每个场景实体对应一行（资产句柄、模型矩阵、GPU 实例槽号、记录状态） | `update_ledger`（发现增删改）、`flush_uploads`（分配槽位） | 整条渲染同步链路 |
| `AssemblyCache`（7.9 新增） | 挂在 `InstanceLedger` 内部的字段 | 可绘制集合（`Entity` → 槽号 / 材质 / 是否半透明）、材质引用计数、待重估实体集合，以及扁平结果 `Vec` | `assembly_update`（由 `draw_frame` 驱动，具体判定闭包由 `drawlist` 注入） | `draw_frame` 组装段到帧末 |
| `lod_dirty` / `model_dirty` | 挂在 `InstanceLedger` 内部的字段 | 模型矩阵和 LOD 表的奇偶双缓冲待同步集合 | 换槽、移动物体、新档位到货、显存淘汰时写入 | `write_model_ring` / `write_lod_table_ring` |
| GPU `presence` 缓冲区 | `InstanceTables` | 本帧所有在场可绘制物体的实例槽号列表（按双帧槽轮换，每帧都要写入完整快照，不可省） | `write_presence_ring` | GPU `build_indirect` 计算着色器 |

这里最关键的设计分工是：**`InstanceLedger` 保存“场景里每个物体的真实状态”，而 `AssemblyCache` 保存“这些物体能不能画的派生投影”**。因为判断能不能画所依赖的全部输入都住在 `InstanceLedger` 里，只要所有行状态没变，投影结果就一定不变——靠这条因果关系，增量维护天然严密，不需要再另起炉灶维护第二套变更监听系统。

## 二、`AssemblyCache` 内部长什么样

```text
AssemblyCache（挂在 InstanceLedger 内部，7.9 新增）
├─ drawable: BTreeMap<Entity, (槽号, 材质 ID, alpha < 1)>   ← 所有当前可绘制的物体，按 Entity 稳定排序
├─ material_refs: HashMap<材质 ID, 引用行数>                ← 正在使用的材质计数表（减到 0 自动移出）
├─ stale: BTreeSet<Entity>                                 ← 等待重新评估的实体集合（各变更点往里加）
├─ slots / materials: Vec                                  ← 扁平化输出缓存，只有集合有变动时才重拼
├─ seeded / rebuild_all / last_floor_anchor / last_lod_generation  ← 触发全量重建的全局条件
└─ rebuilds_total / reevals_total / drained_rows_total     ← 累计统计（供 BRP draw_stats 读取）
```

整套缓存只有三种情况会触发**全量重建**：程序第一帧初始化、6.5 保底粗档开关 `floor_anchor` 翻转、以及 `LodGroups::register` 注册新 LOD 组导致版本号递增。除此以外的所有变化都只做**单行增量重估**：先移掉该实体的旧条目 → 重新评估当前行状态 → 符合条件就插回新条目，并同步增减 `material_refs` 引用计数与半透明计数。

## 三、哪些事件会触发单行重估

判断一行能不能画，要同时满足三个条件：`已分配 GPU 实例槽号`、`对应的网格锚点（按 6.5 开关决定用基准档还是保底档）已驻留 MeshPool`、`所需材质在 Bevy 资产容器里存在`。下面把这三项输入在全生命周期里的所有变化时机列清楚：

| 发生时刻 | 变化内容 | 在哪里标记待重估（`stale`） | 生效时机 |
|---|---|---|---|
| 新建可绘制实体 | `update_ledger` 插入新行（此时 `instance_slot = None`） | 行插入处调用 `mark_assembly_stale` | 同帧 `draw_frame`（尚不可画，暂缓） |
| 资产传完并分配槽位 | `flush_uploads` 处理脏行并调用 `set_instance_slot` | 脏行循环逐行标记 + `set_instance_slot` 内部标记 | 同帧 `draw_frame`（正式进入可绘集） |
| 物体移动或旋转 | `update_ledger` 只更新矩阵并写入 `model_dirty` | **不标记**（能不能画和位置矩阵无关） | 仅同步模型矩阵缓冲，组装零开销 |
| 通过 BRP 原地修改材质 | `mutate_asset` 在 `RemoteLast` 直接改材质字段 | 写入处直接通过 `rows_with_material` 反查受影响实体标脏 | 同帧 `draw_frame`（半透明状态立刻收敛） |
| 材质被其他路径修改（兜底） | 隔帧到达的资产变更事件触发 `mark_dirty` | `mark_dirty` 内部自动标脏 | 当直接写入口未覆盖时兜底 |
| 显存预算或档位触发淘汰 | `residency_tick` 产生淘汰名单 → 下帧 `flush_uploads` 开头调 `pool.retire` | 淘汰出池处用 `rows_with_mesh` + `base_of` 反查（同时标基准档与保底档候选行） | 同帧 `draw_frame`（退出可绘集，暂缓绘制） |
| 材质资产从容器被移除 | 资产事件读取侧收到 `Removed` 事件 | 通过 `rows_with_material` 反查标脏（7.9 新增联动） | 同帧 `draw_frame` |
| 实体被销毁或摘掉网格/材质组件 | `update_ledger` 删除对应行 | 行删除处标脏（重估时发现行已不在，直接清理退出） | 同帧 `draw_frame` |
| 翻转保底粗档开关 | `residency_tick` 在关闭切换时将全行标脏 | `mark_dirty` 标脏 + `last_floor_anchor` 键值比对双保险 | 同帧全量重建 |
| 注册新的 LOD 阶梯组 | `spawn_lod_ladder` 调用 `register` | LOD 版本号跳变触发全量重建 | 同帧全量重建 |

## 四、`draw_frame` 里的借用顺序安排

为了让 Rust 的可变借用（`&mut`）和共享只读借用（`&`）互不打架，`draw_frame` 里把写操作和读操作清清楚楚分成前后两段：

```text
1. drawlist::assemble_update(&mut ledger, sources)     ← 集中消费待重估集（可变借用结束）
2. verify.enabled → verify_assembly(&ledger, ...)      ← 若开了对照校验，拿全量重算结果核对缓存
3. ledger.take_model_dirty() / take_lod_dirty()        ← 顺手取走双缓冲待写名单（可变借用结束）
4. let assembly = ledger.assembly_view()               ← 从这里开始全部只拿只读借用
5. InstanceTables 写入四个 GPU 缓冲区：
     ├─ write_model_ring(model_dirty 切片 + &ledger)
     ├─ write_material_ring(assembly.materials)        ← 7.9 评估后保留全量写入，逻辑简单且开销极低
     ├─ write_presence_ring(assembly.slots)            ← 双帧槽快照，每帧照常写入
     └─ write_lod_table_ring(lod_dirty 切片 + &ledger)
```

`AssemblyView` 是组装结果的一层轻量只读视图（暴露 `slots`、`materials` 和 `alpha_override`）。只要在取视图前把所有 `&mut` 消耗完，后面的 GPU 缓冲区写入以及剔除、遮挡、LOD 诊断统计全都可以无冲突地共享只读数据。

## 五、稳态表现与容易踩的边界

- **完全静止的稳态帧**：`stale` 集合为空，零次重估、零次结果数组重拼；剩下的只有把 `slots` 拷贝进本帧 `presence` 双缓冲的一次连续内存拷贝（`memcpy`）。
- **场景加载期**：每一行恰好重估两次——刚进表时因为还没传上 GPU 判不可绘，上传完分配槽位后重估一次正式入列。实测 `zero_day` 整个加载过程累计重估 14318 次，正好等于 `7159 × 2`。
- **低预算边界反复淘汰与重载（thrash）**：物体被淘汰后在 `flush_uploads` 出池处触发重估退出绘制；等冷却时间过去、相机需求再次触发加载后又标脏传回并重新入列。这里有一个在 7.9 实测踩过的坑：**`residency_tick` 的全静跳过优化（场景和相机都没动时跳过预算扫描）在冷却表非空时必须放行**，因为“等冷却到期重新发起加载”是由时间推进的，不能当成完全静止给拦掉。
- **材质临时被移除又重新插回**：材质被删后对应行重估退场；之后重新插回同 ID 材质时，沿着 4.4 的 `Added` 事件链自动标脏、上传并重估复活。

## 六、BRP 新增的观测与对照校验接口

`draw_stats` 接口新加了两组字段，用来验证增量缓存确实跑对了、且真的省掉了工作量：

- **`assembly`**：返回 `rebuilds_total`（累计全量重建次数）、`reevals_total`（累计单行重估次数）、`drained_rows_total`（累计处理行数）和 `last_drain_rows`（上一帧处理行数），用来直接证明稳态帧做到了零遍历；
- **`verify`**：配合 `drawlist_verify_set` 开关开启对照模式后，每帧都偷偷跑一遍老的全量计算拿来和缓存结果逐项比对，并汇报 `enabled`、`frames_compared_total`、`mismatches_total` 和 `last_mismatch`。它只做正确性验算，绝不影响实际渲染。

## 七、本次改动代码一览

以下统计来自真实变更（`git show --stat`：12 文件，+777 / -103）：

| 文件 | 改动要点 |
|---|---|
| `scene/mechanism/assets/assembly_cache.rs`、`ledger.rs`（+362 行） | 实现 `AssemblyCache`、`assembly_update`、`AssemblyView`、所有变更点标记钩子、`rows_with_material` 反查，并补充 5 条单元测试 |
| `driver/host/drawlist.rs`（+236 行改动） | 退役旧的全量 `assemble`，改为 `drawability_eval` 评估闭包 + `assemble_update` 包装 + `assemble_reference` 对照基准 + `verify_assembly` + `DrawListVerify`，并把四个缓冲区写入函数统一改为只读借用签名 |
| `driver/host/frame.rs`（+47 行） | 把帧循环第 3 步切到增量维护，接上对照校验开关与 `FrameInput.verify`，提前取走奇偶待写集 |
| `scene/mechanism/assets/residency.rs`（+109 行） | 实现全静跳过判断（`TickGateKey` + 五项静止条件 + 冷却表非空放行），并用 `TickResources` 参数包解决 Bevy 系统参数 16 个上限限制 |
| `driver/upload.rs`（+20 行） | 脏行上传后逐行标记重估；显存淘汰出池时同时反查基准档与保底档关联行并标脏 |
| `scene/mechanism/assets/asset_events.rs`（+10 行） | 补上材质被移除（`Removed`）时反查引用行并触发重估的联动 |
| `scene/mechanism/editing/asset_ops.rs`（+16 行） | `mutate_asset` 原地修改材质时当场反查标脏，不等隔帧事件 |
| `scene/mechanism/assets/lod_registry.rs`（+12 行） | `register` 递增换代版本号，作为组装缓存的全量重建触发键 |
| `scene/mechanism/mod.rs`、`driver/host/mod.rs`（+8 行） | 导出 `AssemblyView` 并注册 `DrawListVerify` 资源 |
| `remote/features/draw.rs`、`remote/mod.rs`（+60 行） | 在 `draw_stats` 暴露 `assembly` / `verify` 字段，并注册 `drawlist_verify_set` 开关方法 |
