# GPU 常驻绘制数据流程：从实例登记表到着色器查表

这篇文档沿着数据流向，把 5.1 阶段引入的常驻绘制数据机制完整走一遍：一个物体的数据怎么从 Bevy ECS 里的登记表进入 GPU 显存，着色器又怎么按实例槽号查出它要画的几何、矩阵和材质。读完后，你能清楚掌握三张表各自存什么、什么时候写入安全，以及新增、移动、删除、修改内容这四种操作在每一帧里到底发生了什么。

**核心判断：把“几乎不变的物体定义”放进只写一次的纯显存对象表，把“经常变动的矩阵和材质”放进双帧槽环形缓冲区，CPU 就不再需要每帧给每个物体打包推送 96 B 参数，GPU 也能第一次自己查表画图。** 各验收项与测试数据见 [施工记录](5.1.1-5.1.6-常驻绘制数据施工记录：对象表、模型环与push退役.md)。

> 历史演进说明：5.1 收官时，每个 draw 还需要通过 push constants（推送常量）传 4 B 的实例槽号，材质记录大小也是 32 B。从 5.3 改用间接绘制后，逐 draw 的 push constants 已彻底降为 0 B（槽号改由绘制命令的 `firstInstance` 传进 `@builtin(instance_index)`）；材质记录也在后续逐步扩展（先扩到 64 B，现役步骤 13 为 80 B）。下文涉及历史改动统计时保留 5.1 实数，文件路径则同时标明现行目录位置。

## 一、各级数据都在哪、什么时候写

先看整条链路里，CPU 侧和 GPU 侧分别维护了哪些数据：

```text
CPU 侧：跨帧实例登记表 InstanceLedger（现位于 scene/mechanism/assets/instance_ledger.rs）
  rows: Entity -> InstanceRow { mesh 句柄, material 句柄, 模型矩阵,
                                instance_slot（对象表槽号）, bound（已写入的记录身份）}
  dirty: 本帧有变化、需要检查上传的实体集合
  freed_slots: 删除或换绑后释放的旧槽号，等待 flush 阶段移交延迟回收队列
  model_dirty[2]: 模型环待更新集合（按双帧槽奇偶各记一份）
  stats: 扫描数、处理数、上传字节数、槽位使用量（供远程接口 increment_stats 查询）

GPU 侧：三张常驻数据表 InstanceTables（位于 render/resident/tables/instance_table.rs）
  对象表  DEVICE_LOCAL（纯显存）  131072 槽 × 48 B  每个槽写一次；改定义 = 分新槽 + 旧槽延迟回收
  模型环  HOST_VISIBLE（CPU可写） 2 帧槽 × 131072 × 64 B  每帧只重写移动过的物体
  材质环  HOST_VISIBLE（CPU可写） 2 帧槽 × 65536 × 记录大小  每帧按唯一材质数整表重写
  实例槽分配器：空闲列表 + 延迟回收队列（等全部帧槽的 fence 结束后归还）
  材质槽分配器：只增不回收（AssetId -> 槽号，跨帧固定不变）

描述符集（初始化时写一次，运行期不改动）
  set0: bindless 贴图与采样器表（3.3 既有）
  set1: 每帧相机与灯光 UBO（Uniform Buffer，每帧只读全局参数）
  set2: b0 对象表 / b1 当前帧槽模型环 / b2 当前帧槽材质环（只读 SSBO）

着色器（现位于 shaders/scene/gbuffer/gbuffer_write.wgsl + shaders/common/instance.wgsl）
  顶点着色器：用实例槽号查 objects[slot] 和 models[slot]，把材质槽号用 flat 传给片元着色器
  片元着色器：用材质槽号查 materials[mat_slot]，拿到颜色和贴图下标
```

为什么这三张表不会和 GPU 上正在执行的绘制命令撞车？靠的是三条清楚的读写规则：

| 存储 | 写入时机 | 为什么不会和 GPU 正在执行的绘制冲突 |
|---|---|---|
| 对象表 | 上传阶段（`flush_uploads`）通过 staging（中转缓冲区）批量拷贝 | 读这边：图形提交会等待上传票据（timeline semaphore，时间线信号量）完成；写这边：新分配的槽没人正在读，复用的旧槽必须先等所有帧槽的 fence（栅栏，CPU 等待 GPU 完成任务的同步信号）结束才会归还空闲列表 |
| 模型环 | 绘制准备阶段（`draw_frame`），严格排在 `wait_for_slot` 之后 | `wait_for_slot` 已经等本帧槽上一轮提交的 fence 完成，此时 GPU 正在画的是另一个帧槽，不会碰当前要写的这份缓冲 |
| 材质环 | 同上 | 同上 |

## 二、核心模块分工

5.1 新增与改动的模块各司其职（括号内注明后续重构后的现行路径）：

| 5.1 时期位置 | 现行位置 | 职责 |
|---|---|---|
| `render/resident/tables/instance_table.rs` | 同路径（记录打包逻辑另拆到 `instance_records.rs`） | 三张表的显存缓冲、槽位分配与延迟回收、set2 描述符绑定，以及局部包围盒保守变换函数 |
| `render/core/target/depth.rs` | 同路径 | 独立的深度附件目标与格式定义，减轻帧主文件体积 |
| `driver/host/drawlist.rs` | `driver/drawlist/` 目录 | 枚举本帧可绘制的实例槽号，并把最新数据写入模型环和材质环 |
| `render/resident/assets/mesh_convert.rs` | `render/core/asset/mesh_convert.rs` | 交错打包顶点数据时，顺便扫出这个网格的局部 AABB（轴对齐包围盒） |
| `render/resident/assets/pool.rs` | `render/resident/assets/mesh_pool.rs` + `mesh_slot.rs` | 在 `MeshSlot` 里缓存网格的局部 AABB，供后续构建对象记录使用 |
| `render/core/device/memory/role.rs` | `render/core/device/buffer/allocation/buffer_role.rs` | 新增 `BufferRole::DeviceStorage`，专门给纯显存 SSBO（着色器存储缓冲）使用 |

## 三、四类常见操作的逐帧走读

### 3.1 新增物体（生成实体 → 下一帧上屏）

```text
PostUpdate 阶段（update_ledger）：
  1. 在实例登记表新建一条记录（instance_slot = None，bound = None），加入脏集合。

Last 阶段前段（flush_uploads）：
  2. 处理延迟回收：把 freed_slots 移交给 InstanceTables 的延迟回收队列，
     并对网格池、贴图缓存、对象表三家的延迟回收队列统一执行一次排空（等全部帧槽 fence）。
  3. 扫描脏记录：确认网格已经驻留显存、材质容器里有对应资产后：
     - ensure_material_slot 为材质拿到稳定的材质槽号
     - alloc_object_slot 优先从空闲列表拿一个实例槽（没有再递增分配）
     - 如果这条记录之前有旧槽，把旧槽送进延迟回收队列
     - 把 48 B 对象记录排进本批中转缓冲区
     - 更新记录的 bound 身份，并把实体加入两个帧槽的模型待写集合（model_dirty[0] 和 [1]）
  4. 合批提交传输命令，拿到上传票据号；图形提交会在 GPU 侧等待这个票据完成。

Last 阶段后段（draw_frame，位于 wait_for_slot 之后）：
  5. 枚举当前可绘制的实例槽列表。
  6. 增量写入本帧槽的模型环，全量重写本帧槽的材质环。
  7. 绑定 set0 / set1 / set2 并提交绘制（5.1 时逐 draw 推 4 B 槽号，5.3 起一次间接绘制，0 B 推送）。
  8. 下一帧到来时，另一帧槽的模型待写集合被消费，把新槽的矩阵补写到另一份模型环里。
```

也就是说，**一个新物体在两帧之后，两份模型环就都写好了它的最新矩阵**。在第 N 帧，绘制命令读的是第 N%2 份模型环（刚刚写完）；第 N+1 帧再把矩阵补进另一份模型环。期间 GPU 上还在执行的更早帧，根本没有引用这个新槽，所以不会读到半成品。

### 3.2 移动物体（修改 Transform → 同帧写环，零上传批次）

在 `PostUpdate` 阶段变换传播结束后，`update_ledger` 只需要做两件事：更新登记表里的 `row.model`，再把实体记进双帧槽的 `model_dirty[0]` 和 `model_dirty[1]`。它**不进脏上传集合**，不触发任何中转拷贝批次。

到了本帧 `draw_frame`，CPU 从本帧对应的待写集合里取出这个实体，往本帧模型环里直接写入 64 B 新矩阵，**显存拷贝上传字节数为 0，也不产生上传票据**。如果整个场景都静止不动，两份模型环的写入量都是 0。

### 3.3 删除物体（销毁实体 → 释放旧槽 → 延迟复用）

当实体被销毁或移除网格组件时，`update_ledger` 会把登记表里对应的记录删掉，并把原来的 `instance_slot` 放进纯整数队列 `freed_slots`。

到 `flush_uploads` 开头，这些旧槽被移交给对象表的延迟回收队列——**注意此时不会立刻放回空闲列表**，因为 GPU 上可能还有上一帧的绘制命令正在读这个槽的数据。等下一帧 `flush_uploads` 排空延迟回收队列时，先等待全部帧槽的 fence 完成，确认没有任何旧绘制还在读这些槽了，再把槽号批量放回空闲列表供后续新物体复用。

### 3.4 修改网格或材质内容

- **网格几何数据发生变化**：资产变更事件会让对应记录重新进入脏集合。扫描时拿当前 `(mesh_id, mesh_ticket, material_id)` 和上次记录的身份一对比，由于网格重新上传后 `mesh_ticket` 变了，就会自动分一个新槽写入新的 48 B 对象记录，旧槽送进延迟回收队列。
- **材质颜色、参数或贴图引用发生变化**：扫描时发现 `(mesh_id, mesh_ticket, material_id)` 身份没变，因此**对象表完全不需要换槽，也不触发任何上传批次**。新材质参数会在本帧重写材质环时从资产容器现读出来，下一帧直接生效。哪怕有 10 万个物体共用 5 种材质，改一次材质也只是重写那 5 条材质记录，不会牵连 10 万个对象槽。

## 四、稳态运行、异常处理与后续接口

- **异常保护**：如果对象槽或材质槽达到容量上限（131072 / 65536），或者写入环形缓冲区失败，都会走统一致命错误通道优雅退出，绝不静默截断数据。如果延迟回收队列排空失败，旧槽会安全地多保留一帧等待下次重试，不会造成悬空读取。
- **稳态开销**：当场景静止不变时，`flush_uploads` 发现脏集合为空直接返回（零扫描、零上传）；每帧只需枚举在场槽位、按唯一材质数重写材质环，模型环写入量为 0。
- **给后续阶段留好的接口**：对象表记录里提前存好了网格的局部包围盒，而且 set2 描述符在初始化时就声明了 `COMPUTE` 阶段可见，这是留给 5.2 视锥剔除直接用的；记录里的网格索引范围三参数，则是留给 5.3 间接绘制组装命令用的。

## 五、运行期观测入口

通过远程接口 BRP 的 `increment_stats` 命令，可以查看 `gpu_tables` 字段，里面列出了对象表已用槽数、总容量、延迟回收队列里的在途槽数、累计回收数、材质槽使用量以及每次绘制的推送字节数（`push_bytes_per_draw`，5.3 起为 0）。上传日志里也会分列本批写入了多少条对象记录，以及实例槽和材质槽的存量。

## 六、5.1 历史代码改动统计

以下记录的是 5.1 落地提交（`9c78746d5`，共 17 个文件，+1321 / −303 行）的真实改动分布，部分文件在后续迭代中已拆分重构，表中一并注明现行去向：

**新增文件（3 个，共 925 行）**

- `render/resident/tables/instance_table.rs`（+627）：实现三张表、槽位管理、set2 描述符、字节打包、包围盒保守变换与 4 个单元测试（打包与布局常量现拆至 `instance_records.rs`）。
- `render/core/target/depth.rs`（+144）：把深度附件目标从帧主文件里独立出来，不改变原有行为。
- `driver/host/drawlist.rs`（+154，现拆至 `driver/drawlist/`）：负责槽位枚举与模型环/材质环写入。

**扩展文件（8 个）**

- `driver/upload.rs`（+127/−21，现拆至 `driver/upload/`）：接管 `freed_slots`、扫描时比对记录身份并换槽、在中转缓冲里排布对象记录、补齐日志统计。
- `scene/mechanism/assets/ledger.rs`（+80/−18，现为 `instance_ledger.rs`）：记录新增 `instance_slot` 与 `bound`，增加 `freed_slots` 和双帧槽 `model_dirty`。
- `driver/host/frame.rs`（+93/−68，现拆至 `driver/render_loop/`）：接入绘制列表模块、在 `wait_for_slot` 之后写双环、绑定 set2。
- `render/core/device/memory/role.rs`（+14/−2，现为 `buffer/allocation/buffer_role.rs`）：增加 `BufferRole::DeviceStorage`。
- `render/resident/assets/pool.rs`（+14/−8，现拆为 `mesh_pool.rs` + `mesh_slot.rs`）：让 `MeshSlot` 携带局部包围盒。
- `render/resident/assets/mesh_convert.rs`（+11，现移至 `render/core/asset/mesh_convert.rs`）：转换顶点时顺手算出局部包围盒。
- `remote/edit/objects.rs`（+17/−4）：给 `increment_stats` 增加 `gpu_tables` 统计段。
- `driver/host/init.rs`（+25/−10，现为 `driver/vulkan_lifecycle.rs`）：把 `InstanceTables` 接入初始化和逆序销毁链，管线创建传入 set2 布局。

**精简与替换（6 个）**

- `render/core/pipeline/`（删除旧 96 B 打包器约 70 行）：把逐 draw 推送常量从 96 B 缩到 4 B（5.3 起进一步清零），管线布局改为三个描述符集。
- `driver/host/frame.rs`（净减 161 行）：迁出深度目标，绘制循环改传 4 B 实例槽号并绑定三个描述符集。
- `shaders/common/instance.wgsl` 与场景绘制着色器（+59/−31）：改为从三张表读取几何、矩阵和材质参数，片元着色器通过 `flat` 变量接收材质槽号。
- `render/mod.rs`、`driver/host/mod.rs`、`examples/upload_probe.rs`：同步模块导出与调用参数。
