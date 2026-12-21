# GPU 资源寿命与失败恢复流程：4.5 规则重写后的完整机制

4.5 并没有引入一条全新的功能管线，但它把前面 4.1～4.4 留下的 21 个深层隐患（F1～F21）一次性转正修复，重写了四条决定稳定性的核心规则：贴图改内容后槽位怎么换（F1）、采样器归谁所有（F2）、销毁 GPU 资源要等哪几个条件（F3），以及资产失败与复活事件怎么排序（F4）。

**4.5 用四条硬规矩堵死了资源寿命与状态同步里的竞态漏洞：贴图更新一律分配新槽、采样器由描述符表统一拥有、销毁必须同时等帧栅栏和上传完成序号、失败记录与复活合并进同一个事件系统。**

相关背景与逐项验证记录见 [4.5 段总览](README.md) 与 [4.5 施工记录](4.5.1-4.5.6-缺陷修复施工记录：待修复清单转正与判定线验证.md)。

## 一、各核心模块在 4.5 中的规则调整

下表汇总了 4.5 改写后各核心状态结构的新规矩（路径按 4.5 时的布局列出，文末附现行重构路径对照）：

| 模块或状态结构 | 位置（4.5 阶段路径） | 4.5 改写了什么规矩 |
|---|---|---|
| `InstanceLedger`（实体记录表） | `scene/mechanism/assets/ledger.rs` | 订正统计口径：单帧计数每帧清零重算，累计失效次数（`asset_invalidations_total`）只增不减，当前存量（`asset_invalidations_current`）单独展示 |
| `AssetReadiness`（就绪状态表） | `scene/mechanism/assets/asset_readiness.rs` | **统一写入入口**：`note_failure`、`revive`、`clear` 全部统一由单个事件系统调用，本文件只保留数据结构定义 |
| `AssetInvalidations` / `AssetRetirements` | `scene/mechanism/assets/asset_events.rs` | 补齐事件处理规则：`Unused` 同步清理失败记录（F8）、`Added` 无条件复活并重标受影响实体（F9）、失败记录先于事件复活执行（F4） |
| `BindlessTextureTable.samplers`（新增） | `render/resident/tables/bindless_texture_table.rs` | 采样器所有权统一交给描述符表：表内按槽号自建并持有 `VkSampler`，不再挂在某张贴图上（F2） |
| `BindlessTextureTable.retired_*` | `render/resident/tables/bindless_texture_table.rs` | 槽位回收变成内容重传的常规路径（F1），待销毁的采样器对象随槽位一起等待统一清理 |
| `ImageCache`（驻留表与延迟回收队列） | `render/resident/assets/images.rs` | 延迟回收队列条目改成 `(GpuImage, Ticket)` 绑定上传完成序号（F3）；用 `swap_commit` 取代早期的原地覆写（F1） |
| `MeshPool`（延迟回收队列） | `render/resident/assets/pool.rs` | 延迟回收条目同样附带上传完成序号（`+ticket`），清理时强制检查双条件（F3） |
| `AtlasGpu`（字体图集） | `render/passes/overlay/atlas_gpu.rs` | 旧代图集接入延迟回收队列并附带上传序号，挂载到上传阶段统一的帧初清理点（F15） |
| `teardown_vulkan` / `ContextInitGuard` | `driver/host/init.rs` | 退出路径先调 `device_wait_idle` 再按依赖反序拆除（F12）；`Context::new` 中途失败由 `ContextInitGuard` 自动回滚 |

> 现行代码路径提示：后续重构中，`ledger.rs` 更名为 `scene/mechanism/assets/instance_ledger.rs`，`images.rs` 与 `pool.rs` 更名为 `render/resident/assets/image_cache.rs` 与 `mesh_pool.rs`，`driver/upload.rs` 拆入 `driver/upload/`，`driver/host/init.rs` 迁至 `driver/vulkan_lifecycle.rs`，`atlas_gpu.rs` 迁至 `render/passes/overlay/resources/atlas_gpu.rs`，`swapchain.rs` 迁至 `render/core/device/swapchain/mod.rs`，`ContextInitGuard` 位于 `render/core/device/context/init.rs`。

## 二、四个关键时刻的完整流转

### 时刻一：同编号贴图修改内容（F1、F2、F6）

4.2 早期实现曾尝试在原纹理槽上覆写描述符，但如果有旧帧正在 GPU 上执行，旧帧会撞上正在被改写的槽位。4.5 把这条路径彻底改写为“发新槽 + 退旧槽”：

1. 调用方通过 `Assets::get_mut` 修改贴图，容器发出 `AssetEvent::Modified`。下一帧事件系统收到后，把该编号加入失效集合，同时调用 `revive_*` 解除它可能带有的历史失败标记（F6）。
2. `flush_uploads` 扫描待处理实体，看到失效标记后允许重传，把它放进本次替换上传列表。
3. 贴图数据转换并提交给传输队列，拿到新的上传完成序号（timeline semaphore 序号）。
4. **分配全新纹理槽（F1 关键改动）**：调用 `BindlessTextureTable::publish(view, key)` 申请一个**全新的纹理槽位**，彻底删除旧的 `rebind` 原槽重写逻辑。如果这个采样器参数组合（`key`）是首次出现，由描述符表自己创建并保管 `VkSampler`（F2）。
5. **切换映射并延迟回收旧资源**：调用 `image_cache.swap_commit`，把旧 `GpuImage` 连同它的旧上传序号一起送进延迟回收队列，把旧纹理槽放进 `retired_textures`。只有当新旧条目用了不同的采样器槽、且没有其他贴图还在共享旧采样器槽时，旧采样器槽才会退场（对应的 `VkSampler` 随之进入待销毁队列）。最后把新贴图、新序号、新槽号登记为当前活跃驻留项。
6. 过渡期间，正在 GPU 上画旧帧的命令通过旧槽继续安全读取延迟回收队列里的旧图，新帧则通过新槽读取新图——用“旧图多活一帧”的极小代价，换来完全的并发安全。

### 时刻二：每帧上传开头的统一清理点（F2、F3、F15）

每一帧 `flush_uploads` 的步骤 0，所有待销毁的 GPU 资源都会汇合到同一个清理点：

```text
ImageCache 延迟回收队列 ─┐
MeshPool 延迟回收队列  ──┼─→ 仅当队列非空时才等待两个条件：
AtlasGpu 延迟回收队列  ──┘   1. 帧槽 fence（确保图形侧最后一次绘制已经结束）
                             2. 上传完成序号（时间线信号量，确保传输拷贝已经结束，F3）
                                ↓
                       两个条件都满足后再真正释放：
                       - 销毁旧 GpuImage / 旧 AtlasGpu，归还网格显存区间到空闲列表
                       - tables.drain_retired_slots：归还纹理槽与采样器槽
                       - 此刻才调用 vkDestroySampler 销毁退场的采样器对象（F2）
```

**为什么要同时等“上传完成序号”，不能只等帧栅栏（fence）？（F3 的核心原因）**  
假设窗口最小化期间停止了画面绘制，但后台还在加载并卸载资产：`flush_uploads` 依然会向传输队列提交上传任务，而图形队列没有任何新提交。这时帧栅栏本来就是完成状态，并不代表刚才发出去的传输拷贝已经结束。如果没有“等上传完成序号”这把锁，旧贴图或旧网格就可能在传输队列还没拷贝完时就被提前销毁。双条件等待把这个边界彻底封死。

### 时刻三：加载失败、清理与复活的单入口顺序（F4、F6～F10）

在 4.5 之前，监听加载失败和监听资产事件分属两个独立系统（`track_asset_failures` 和 `propagate_asset_changes`）。因为调度顺序不固定，同一帧里“清除失败标记”和“重新标记实体待处理”可能互相覆盖，在 CPU 上就会复现出待处理行数时而为 1、时而为 0 的不稳定现象。

4.5 彻底删掉了独立的 `track_asset_failures`，把所有逻辑合并进 `propagate_asset_changes` 单个系统，按严格顺序执行四步：

```text
1. 读取三类 AssetLoadFailedEvent → 全部先调用 note_failure（记入失败集合、累加统计、打 warn 日志）
2. 读取三类 AssetEvent 并按事件类型分流：
   - Modified → 写入失效集合 + revive（允许修好数据后重新上传，F6）
   - Removed  → 写入待回收集合 + clear_failure（卸载时清掉失败记录）
   - Unused   → 累加 unused 统计 + clear_failure（F8：未到货就失败的资产卸载时只发 Unused，
                如果不顺手清理，失败集合会只增不减）
   - Added    → revive + 强制加入待唤醒实体集（F9：同一个编号被卸载后再重新插入时，
                引用它的实体行之前已经“干净”了，不强制重标就永远不会重新上传）
3. 提前返回检查纳入所有待唤醒集合（F7：确保材质复活不会被早退分支漏掉）
4. 每帧都刷新单帧窗口统计（F10：没有事件的帧把本帧计数归零，不残留上一帧的数字）
```

### 时刻四：初始化半途失败与退出清理（F12、F13）

不仅正常运行和资产卸载要守住“GPU 还在用就不能销毁”的底线，启动失败和程序退出同样不能破例：

- **正常退出**：`teardown_vulkan` 会先调用 `device_wait_idle()` 等 GPU 完全停下，再按与创建相反的顺序逐个拆除资源（早期临时过渡用的 `InitDrainGuard` 已退役）。
- **设备初始化半途失败**：`try_init_vulkan` 是一条用 `?` 串联的初始化链；`Context::new` 如果建到一半出错，由 `ContextInitGuard` 负责按顺序清理已经创建出来的部分对象。
- **交换链（`Swapchain`）创建半途失败（F13）**：如果 `Swapchain::new` 在创建图像视图（views）或信号量（semaphores）时中途报错，会把已经建好的视图逐个销毁并就地销毁交换链本身——绝不会把半成品对象留在窗口句柄（HWND）上，避免后续重建交换链时一直报 `NATIVE_WINDOW_IN_USE`。

## 三、改动前后行为对照

| 场景 | 4.5 改动前 | 4.5 改动后 |
|---|---|---|
| 稳态帧（无事件、无待处理实体） | 零扫描、零上传 | 保持零扫描、零上传（单帧统计每帧清零，无额外开销） |
| 同编号贴图改内容重传 | 原槽覆写描述符，存在旧帧并发读风险 | 分配全新纹理槽，旧槽与旧图进延迟回收队列 |
| 多贴图共享采样器时卸载首张贴图 | 采样器挂在单张贴图上，卸载后共享槽句柄悬空 | 采样器由描述符表统一持有，最后使用者退场才销毁 |
| 窗口最小化期间加载后马上卸载 | 清理只等帧栅栏，可能撞上未结束的传输拷贝 | 同时等待帧栅栏和上传完成序号，绝不提前销毁 |
| Vulkan 初始化中途失败 | 部分已建对象可能带着未完成 GPU 任务直接析构 | 护栏先清理/回滚，交换链全有或全无，不泄漏窗口句柄 |
| BRP 传入非法资产路径 | 内部直接 panic 绕过协议返回 | 规范返回 JSON-RPC `-32602` 参数错误 |
| 组合修改命令中某一项失败 | 前面几项已经写入生效，留下改了一半的半成品 | 整条请求原子拒绝，零副作用 |
| UI 字体图集（`AtlasGpu`）换代 | 旧代图集与程序同寿，占用持续增长 | 旧代进入延迟回收队列，在统一清理点按双条件销毁 |

## 四、三批改动文件分组概览

4.5 没有新增业务模块，三批提交共改动 39 个文件（`+799 / −456` 行，另含 Bevy fork 中 `bevy_remote` 的 `http.rs` 一处 `+14 / −0` 修复）：

| 批次 | 对应编号与提交 | 主要改动范围 |
|---|---|---|
| 第一批（事件与状态同步） | F4、F6～F10（`005c6f594`，8 文件 `+281 / −176`） | 把失败记录合并进 `asset_events.rs` 单系统并补齐事件规则；精简 `asset_readiness.rs`；调整 `upload.rs` 中的剔除判断与待处理统计的更新时机；修正 `ledger.rs` 与 `remote/edit/objects.rs` 统计口径 |
| 第二批（GPU 寿命与所有权） | F1～F3、F12～F15（`b5ce31b3d`，9 文件 `+321 / −220`） | `bindless_texture_table.rs` 托管采样器本体、删掉 `rebind`；`images.rs` 与 `pool.rs` 延迟回收队列绑定上传完成序号；`init.rs` 与 `swapchain.rs` 补齐退出等待清理和半建回滚；`frame.rs` 与 `paint.rs` 接入字体图集延迟回收 |
| 第三批（防御校验与细节统一） | F16～F21 + P3（`e05b03215`，22 文件 `+197 / −60`） | `remote.rs`、`mesh_convert.rs`、`material_hook.rs`、`camera.rs`、`swapchain.rs` 以及 Bevy `http.rs` 的参数防御、单点修正与文档/注释同步 |
