# 异步就绪流程：从发起加载请求到模型上屏的完整过程

在 Bevy 里，运行时调用 `AssetServer::load` 不会原地等文件从磁盘读完，而是立刻返回一个“还在加载中”的句柄。4.3 解决的正是“资产还没到货”这段时间该怎么管理：怎么知道谁还在等、等了多少帧、加载失败了怎么停手、物体中途被删了怎么取消上传。

**就绪状态表（`AssetReadiness`）是纯 CPU 侧的轻量追踪结构，不新增任何 Vulkan 同步代码：没到货的资产先进入等待列表并逐帧累加等待帧数，绘制阶段直接跳过未就绪的实体，既不会读到空槽，也不会因为加载失败陷入死循环重试。**

相关总览和实施拆分见 [4.3 段总览](README.md) 与 [4.3 施工计划](施工计划：异步就绪与失败取消.md)，实测记录见 [4.3 施工记录](4.3.1-4.3.4-异步就绪施工记录：pending账面、失败取消与动态加载.md)。

## 一、五个状态层级：各管什么，谁写谁读

一个引用了“未到货资产”的实体，从创建到真正画在屏幕上，一共会经过五个状态层。前四层里的实体表、失效集合和 GPU 缓存在 4.1 / 4.2 已经建好，4.3 补齐的是第 ④ 层“就绪状态表”：

| 层级 | 状态结构 | 管理粒度 | 谁负责写入 | 谁负责读取 |
|---|---|---|---|---|
| ① 场景组件 | `Mesh3d` 等 ECS 组件 | 实体 | 任意写入方（BRP、UI、游戏代码） | `update_ledger`（组件变更检测） |
| ② 实体记录表 | `InstanceLedger`（实体行 + 待处理队列） | 实体 | `update_ledger` 及资产事件唤醒 | `flush_uploads`（扫描待处理行）、DrawList 组装 |
| ③ 失效集合 | `AssetInvalidations`（待替换内容的资产编号） | 资产（已驻留，需要换新） | 4.2 事件监听系统（`Modified`） | `flush_uploads`（查无或失效才传） |
| ④ **就绪状态表** | `AssetReadiness`（等待列表 `pending` + 失败集合 `failed`） | 资产（尚未驻留，正在等待） | `flush_uploads`（登记、到货、剔除、核对）+ 失败事件监听 | `flush_uploads`（三态判断）、`increment_stats` 统计接口 |
| ⑤ GPU 驻留缓存 | `MeshPool` / `ImageCache` + 上传完成序号 | 资产 | `flush_uploads`（确认提交成功才登记） | DrawList 组装（现查）、图形提交（等时间线信号量） |

这五层之间有三条很清晰的边界：

- ② 按实体管理，③④⑤ 按资产编号管理，多个实体共享同一资产时只记一份等待状态。
- ③ 和 ④ 管的正好是相反阶段：失效集合管“已经有旧内容在显存里、现在要换新”，就绪状态表管“显存里还什么都没有、正在等它到货”。
- ⑤ 里“上传完之后 GPU 才能画”的硬件同步，早在 3.2.4 就由上传完成序号（timeline semaphore，时间线信号量）解决掉了，所以 4.3 的就绪状态表不需要碰一行 Vulkan 代码。

## 二、涉及的模块与职责

- `scene/mechanism/assets/asset_readiness.rs`（4.3 新增）：定义 `AssetReadiness` 数据结构，包含等待列表、失败集合以及 10 项统计指标（`ReadinessStats`）。最初的独立失败监听系统在 4.5 已合并进 `asset_events.rs` 的 `propagate_asset_changes`，以便统一事件处理顺序。
- `driver/upload/`（4.3 时为 `driver/upload.rs`）：把资产检查从“已驻留 / 未驻留”两态扩展为“已完成 / 已失败 / 等待中”三态；文件未到货时登记 `mark_pending_*`，提交成功时调用 `arrive`，每帧末尾统一调用 `reconcile` 推进等待帧数并清理已取消的项（空批次提前返回时也会照常执行）。
- `scene/mechanism/editing/object_ops.rs`：提供三个可复用的加载操作（替换现有实体的网格、克隆实体并挂载新加载的网格、替换材质的贴图槽）。
- `remote/edit/assets.rs` 与 `remote/mod.rs`：对外暴露 `load_mesh` 和 `load_image` 两个 BRP（Bevy Remote Protocol）远程命令。
- `remote/edit/objects.rs`：在 `increment_stats` 统计接口里补充就绪状态统计段。
- `main.rs`：注册 `AshReadinessPlugin`（排在资产事件监听之后）。
- `tools/brp.py`：新增 `load-mesh` 和 `load-image` 两个命令行子命令，方便测试。

## 三、按时间顺序走一遍：一次 `load_mesh` 请求的完整历程

以执行命令 `brp.py load-mesh --path "models/x.gltf#Mesh0/Primitive0" --source <源实体>` 为例，看看正常、失败、取消和稳态四条分支分别是怎么走的：

### 1. 正常加载到上屏

1. **第 T0 帧（`RemoteLast`，BRP 请求处理）**：调用 `AssetServer::load`，引擎立刻返回一个“加载中”的句柄（此时 `AssetId` 已经定下来）。处理函数克隆源实体的基本结构，把新实体的 `Mesh3d` 换成这个句柄，马上返回 `{entity, mesh: AssetId, state: "loading"}`，不会卡住等文件读完。
2. **第 T1 帧（`PostUpdate`）**：`update_ledger` 通过 `Changed<Mesh3d>` 发现这个新实体，把它加入实体记录表并打上待处理标记。同时，事件系统扫描 `AssetLoadFailedEvent`（此时还没出任何错）。
3. **第 T1～Tn 帧（`Last`，`flush_uploads` 与绘制）**：
   - 上传系统检查这个待处理实体：网格在 `MeshPool` 里查不到，也不在失败集合里，于是尝试从 `Assets<Mesh>` 取数据；文件还没读完所以取不到，便调用 `mark_pending_mesh` 把该编号记入等待列表（初始等待帧数为 0），本批跳过上传，实体保持待处理标记。
   - 之后每一帧末尾，`reconcile` 都会给“本帧依然有实体在等”的资产把等待帧数加 1，跨帧累计出真实等待时长。
   - 同帧组装绘制列表（DrawList）时，发现这个实体的网格还没驻留，便整行跳过——实体在场景树里可见，画面上暂时不画它，绝不会去读空显存。
4. **第 Tn 帧（资产到货）**：后台加载完成，`Assets::get` 命中数据。`flush_uploads` 完成格式转换、确认显存容量、打包提交；**只有提交成功后**才登记进 `MeshPool` 并调用 `arrive` 把该编号移出等待列表，同时更新到货次数（`arrivals`）和等待帧数记录（`last_arrival_wait`）。下一帧绘制时，DrawList 查到已驻留，模型正式上屏。

### 2. 加载失败分支

文件路径不存在或内容损坏这类错误，通常要过一小段延迟才会被后台的 `AssetServer` 探测出来（实测大约 0.4 秒，约 25 帧；在这之前，该资产如实呆在等待列表里）。

- 收到 `AssetLoadFailedEvent` 后，事件系统把该编号记入失败集合，并打印一条明显的警告日志。
- 下一帧 `flush_uploads` 扫描到这个实体时，看到网格已经标记为失败；只要这个实体身上没有其他还在等待的贴图或资源，就清除它的待处理标记并将它移出待处理队列（统计 `failed_rows_cleared_total` 加 1）。
- 从这一刻起，这个失败资产彻底退出重试循环，**不会每帧白跑检查**。如果后来修好了磁盘文件，触发重载带来的 `Added` / `Modified` 事件是唯一的恢复入口。实体本身仍留在记录表里，但绘制阶段会持续跳过它，屏幕上不显示坏对象。

### 3. 中途取消分支

如果在等待到货期间，引用这份资产的实体被删掉了（`despawn`），或者被换成了别的网格：

- 实体记录表先把这一行清掉（或改指新句柄）。
- 本帧上传结束执行 `reconcile` 时，发现该编号已经不在“本帧仍有实体引用”的集合里，立刻把它从等待列表移除，并让 `cancelled_total` 计数加 1。
- 哪怕这个文件稍后才从磁盘读完，因为已经没有任何待处理实体引用它，上传系统结构上就不会触发上传。实测一个 64 MB 的大资产在引用实体删除后才到货，GPU 上传字节数纹丝不动，始终为 0。

### 4. 稳态表现

所有资产都驻留之后，等待列表为空、待处理队列为空，上传系统每帧直接提前返回，零扫描、零上传，完全保持 4.1 建立的零开销基准；就绪状态表只是静静待在内存里，各项运行中计数都为 0。

## 四、三种结局对照

| 结局 | 等待列表（`pending`） | 实体待处理标记 | 统计计数变化 | 屏幕画面表现 |
|---|---|---|---|---|
| 正常到货（`arrive`） | 移除 | 清除 | `arrivals` +1，记录等待帧数 | 提交成功后的下一帧上屏 |
| 加载失败（`expel` / `note_failure`） | 移除并记入失败集合 | 实体无其他等待项时清除 | `failures` 与 `failed_rows_cleared_total` 递增 | 一直跳过不画，直到重载恢复 |
| 中途取消（`reconcile` 清理） | 移除 | 随实体删除或改绑已清理 | `cancelled_total` +1 | 从未出现，到货后也不上传 |

## 五、4.3 阶段代码改动概览

4.3 阶段的主提交（`07325dc87`）共涉及 10 个文件，新增 639 行、删减 34 行，几个关键设计取舍非常值得留意：

- **新增 `scene/mechanism/assets/asset_readiness.rs`（+292 行）**：实现 `AssetReadiness` 资源（网格/贴图两份等待表 + 三份失败集合 + 10 项统计）、六个状态更新接口（`mark` / `arrive` / `expel` / `revive` / `reconcile` / 失败登记）以及 `AshReadinessPlugin`。
  - **关键取舍**：失败事件监听只负责记下“哪个资产失败了”，绝不直接动手删实体的待处理标记；实体要不要移出队列，统一交给 `flush_uploads` 汇总整行状态后裁决——因为一个实体可能同时挂着一个失败的贴图和一个还在加载中的网格，不能因为贴图失败就把整个实体提前踢出队列。
- **扩展上传编排 `driver/upload.rs`（主体约 +85 / −34 行，现已拆至 `driver/upload/`）**：扫描段改为三态判断；准备段查不到资产调用 `mark_pending_*`，格式转换被拒则调用 `expel`；提交成功调用 `arrive`；收尾统一调用 `reconcile`（空批次路径同样执行，保证等待帧数准确累加）。
  - **关键取舍**：取消判断放在每帧收尾用“本帧仍被标记的资产集合”统一核对，而不是分散在各种删实体、换句柄事件里逐个扣减——这样就能以“本帧到底还有没有实体在等”作为唯一事实，避免跨帧时序错乱导致误判取消。
- **扩展编辑与远程接口**：
  - `scene/mechanism/editing/object_ops.rs`（+98 行）：新增 `load_mesh_rebind`、`spawn_with_loaded_mesh`、`load_image_slot` 以及 `MaterialAssetMissing` 错误（注意 `AssetServer::load` 接收 `AssetPath<'static>`，传入的 `&str` 需要转成拥有所有权的字符串）。
  - `remote/edit/assets.rs`（+94 行）：新增 `load_mesh_cmd`（`entity` 或 `source` 二选一）与 `load_image_cmd`，复用 `remote/edit/objects.rs` 的错误转换逻辑。
  - `remote/edit/objects.rs`（+36 行）：在 `increment_stats` 中补充 10 项就绪状态读数。
  - `remote.rs`（+11 行）、`main.rs`（+5 行）、`scene/{mod.rs, mechanism/mod.rs}`（+11 行）完成模块注册与导出；`tools/brp.py`（+41 行）补充命令行封装。
- **刻意零改动的三块代码**：实体记录表 `InstanceLedger` 零改动（等待状态属于资产粒度，不塞进实体行）；`AssetInvalidations` 零改动（4.2 的失效语义保持独立）；所有 Vulkan 代码零改动（上传完成序号早在 3.2.4 就已就位）。
