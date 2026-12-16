# 资产变更流程：从修改内容到 GPU 更新的完整流转

当游戏代码、调试面板或远程接口通过 `Assets::get_mut` 修改了一份已经在显存里的网格、贴图或材质时，这个改动怎么一步步穿过引擎各个模块，最终变成屏幕上的新画面？本文沿着时间顺序把整条路径走一遍。

**失效记录和重新上传都按 `AssetId`（资产编号）来追踪，实体记录表只保存句柄不保存 GPU 槽位，绘制阶段每帧现查最新槽位——因此不管多少个实体共享同一份资产，改一次内容都只重传一份，过渡帧继续画旧内容，不会闪白。**

关于完整实测验收可见 [4.2 施工记录](4.2.1-4.2.5-资产增量施工记录：事件读侧、失效联动与同柄重传.md)，关于为什么 `AssetId` 不随内容改变可见 [AssetId 变更语义讲解](AssetId变更语义：两条变更通道、Id稳定性取舍与驻留失效实现.md)。

## 一、整体流转：六个处理环节

从外部修改资产内容，到 GPU 画出最新画面，数据会按顺序经过六个环节：

```text
BRP / egui / 游戏代码
   │ 调用 Assets::get_mut 原地修改同 AssetId 的内容    ← asset_ops.rs（写入封装）
   ▼
Assets<T> 容器 ──发出── AssetEvent::Modified          ← bevy_asset（引擎自带）
   │
   │ 下一帧 PostUpdate
   ▼
asset_events.rs（事件监听与发现）
   ├─ AssetInvalidations：把 mesh / image 编号放进失效集合
   └─ InstanceLedger：把所有引用该资产的实体行重新打上待处理标记
   │
   │ 同帧 Last（上传阶段）
   ▼
flush_uploads（上传编排）
   ├─ 扫描待处理实体行：凡是“尚未驻留”或“在失效集合中”的资产进入本批重传
   ├─ mesh：分配新显存区间上传 → MeshPool::replace 原子切换映射（旧区间待回收）
   ├─ image：旧图移入 ImageCache 延迟回收队列 → 上传新图 → publish 新槽 + swap_commit（旧槽待回收）
   └─ 提交成功后清除失效标记（失败则保留标记，留到下一帧重试）
   │
   │ 同帧 Last（绘制阶段）
   ▼
DrawList 组装：每行按 row.mesh.id() 现查 MeshPool / ImageCache
   → 拿到最新显存区间和纹理槽 → 录制绘制命令 → 屏幕出现新内容
```

> 说明：贴图更新在 4.2 最初落地时曾使用原槽覆写，在 4.5 修复中已正式升级为上图所示的“分配新纹理槽 + 旧槽延迟回收”，彻底避免覆写正在被 GPU 读取的旧描述符。

## 二、各模块分工

整条链路的依赖关系严格单向：**协议层 → 场景层 → 渲染层**。下表按 4.2 落地时的结构列出每层职责：

| 模块文件（4.2 阶段路径） | 所属层级 | 一句话职责 |
|---|---|---|
| `remote/edit/assets.rs` | 协议薄壳 | 接收 BRP（Bevy Remote Protocol，远程调试协议）的 `ash_renderer/mutate_asset` JSON 请求，调用场景层接口并把错误翻译成协议错误码 |
| `scene/mechanism/editing/asset_ops.rs` | 写入封装 | 把四种修改操作（材质参数、材质贴图槽、网格顶点、贴图像素）统一落成 `Assets::get_mut`，自动触发 `Modified` 事件，调用方不用操心通知渲染器 |
| `scene/mechanism/assets/asset_events.rs` | 事件发现 | 监听 `AssetEvent`，把修改的编号写入失效集合、把引用该资产的实体行重新标记待处理并更新统计；对 `Removed` / `Unused` 在 4.2 阶段只计数不处理（回收在 4.4 接入） |
| `scene/mechanism/assets/ledger.rs` | 实体记录表 | 补充 `mark_dirty` 入口供资产事件调用，并增加事件统计字段；实体行本身的结构不动 |
| `driver/upload.rs` | 上传编排 | 把上传判断放宽为“查无或失效才传”；按是否失效分流首次提交与替换提交；帧初清理延迟回收队列；提交成功后清除失效标记 |
| `render/resident/assets/pool.rs` | 网格驻留池 | 新增 `MeshPool::replace` 切换映射，不覆写旧显存区间，确保正在执行的绘制安全读取旧数据（旧区间空间复用在 4.4 接管） |
| `render/resident/assets/images.rs` | 贴图驻留缓存 | 新增 `ImageCache::swap_commit` 把旧图移入延迟回收队列，以及 `drain_graveyard` 等上传完成序号和帧栅栏（fence）双条件满足后再销毁 |
| `render/resident/tables/bindless_texture_table.rs` | 描述符表 | `BindlessTextureTable::publish` 分配全新纹理槽并写入描述符，旧槽通过 `retire` 进入待回收列表，等旧帧画完再复用 |

> 现行代码路径提示：后续重构中，`ledger.rs` 已更名为 `scene/mechanism/assets/instance_ledger.rs`，`driver/upload.rs` 已拆分为 `driver/upload/` 目录（`mod.rs`、`row_scan.rs`、`prepare.rs`、`batch.rs`、`reclaim.rs`），`pool.rs` 和 `images.rs` 分别更名为 `render/resident/assets/mesh_pool.rs` 和 `image_cache.rs`，核心分工与流转不变。

## 三、按时间顺序走一遍：修改网格内容时发生了什么

假设场景里有两个实体共享同一个网格（一个原件、一个克隆），现在我们修改这个网格的顶点数据：

1. **第 N 帧 · `RemoteLast`**：远程接口调用 `mutate_asset`，从实体上拿到网格句柄，再通过 `Assets::get_mut` 修改顶点数据。`Assets<Mesh>` 容器把 `AssetEvent::Modified { id }` 排进事件队列。此时 GPU 上正在画第 N 帧，旧显存区间原封不动，画面不受干扰。
2. **第 N+1 帧 · `First`**：Bevy 的双缓冲消息队列翻转，上一帧排进去的 `Modified` 事件在这一帧变得可读。
3. **第 N+1 帧 · `PostUpdate`**：实体记录表先完成本帧对象变更检查，紧接着 `propagate_asset_changes` 运行。它读到这个网格的 `Modified` 事件后，把编号加入 `AssetInvalidations`，再扫一遍实体记录表，给所有引用了该网格的实体行调用 `mark_dirty`（本例会标记原件和克隆两行），同时事件计数加 1。
4. **第 N+1 帧 · `Last`（`flush_uploads`）**：上传系统只扫描待处理的实体行，发现这个网格“虽然已经在缓存里，但正处在失效集合中”，于是把它放进重传批次（两行引用同一个编号，去重后只传一份）。接着转换新顶点数据、检查显存容量（必要时扩容迁移）、**分配一块全新的显存区间**上传并提交拿到上传完成序号。提交成功后，调用 `pool.replace` 把缓存条目从旧区间切到新区间，最后把该编号从失效集合中清除。全过程对旧区间只读不写，正在 GPU 上画图的旧帧零风险。
5. **第 N+1 帧 · `Last`（`draw_frame`）**：组装绘制列表时，两个实体行各自现查 `pool.resident(id)`，直接拿到新的显存区间，这一帧屏幕上立刻显示修改后的网格。**修改内容后，下一帧就完成上传并同帧生效。**

另外两种资产在这条流程里只有局部差异：

- **贴图（`Image`）的差别在第 4 步后半段**：旧的 `GpuImage` 不能在缓存切换时立刻释放，因为正在 GPU 上执行的旧帧可能还在采样它。因此 `swap_commit` 会把旧图移进延迟回收队列，新图通过 `publish` 分配**全新的纹理槽**并写入新映射，旧槽位进入待回收列表。到了下一帧上传开头，等所有在执行帧的栅栏（fence）和上传完成序号都就绪后，才真正销毁队列里的旧图并回收旧槽。过渡期间，旧帧走旧槽读旧图，新帧走新槽读新图，两边都有完整对象活着。
- **材质（`StandardMaterial`）没有长期显存缓存**：材质的数值参数每帧都直接从 `Assets<StandardMaterial>` 读取并写进 UBO，改参数不需要上传批次。收到 `Modified` 事件时，系统只是把引用该材质的实体行重新标记为待处理，让 `flush_uploads` 重新检查它挂载的五个贴图槽——只有当贴图槽换指向了未上传的新贴图时，才会真正触发贴图上传。

## 四、异常情况与稳态表现

- **资产还没读完或数据转换被拒**：重传批次跳过这项资产，但**失效标记继续保留**、引用它的实体行也维持待处理状态，留到下一帧自动重试。只有真正提交成功后，失效标记才会被清除，不会把变更弄丢。
- **场景处于稳态（无改动）**：事件队列为空时，监听系统直接提前返回，不扫描实体表；待处理队列为空时，上传系统直接提前返回，零上传；延迟回收队列为空时，清理阶段零等待、零开销。
- **没有任何实体引用的资产被修改了**：它的编号会留在失效集合里，因为没有实体触发扫描，不会白白上传；后续若重新被实体引用或被卸载，会随正常流程自然处理。
- **对比 4.1 的更换句柄通道**：更换句柄（4.1）改的是实体记录表里的绑定关系、不碰原资产的内容；原地改内容（4.2）动的是资产驻留条目、不动实体记录表的行结构。两条通道最终汇入同一个待处理实体队列，共用一套上传编排。

## 五、4.2 阶段代码改动概览

4.2 阶段的主提交（`92a017942`）共涉及 14 个文件，净增 763 行、删减 35 行，职责切分非常干净：

- **新增三个文件（纯 CPU 侧发现与编辑接口，零 Vulkan 代码）**：
  - `scene/mechanism/assets/asset_events.rs`（180 行）：用三个带类型的 `MessageReader` 分别读取网格、贴图、材质的 `AssetEvent`；`Modified` 写入失效集合并唤醒引用行，其他变体暂只计数，无事件时直接返回。`AssetInvalidations` 是发现侧和上传侧之间唯一的交接结构，内部只包含网格和贴图两个 `HashSet`。
  - `scene/mechanism/editing/asset_ops.rs`（215 行）：提供 `mutate_asset`，按实体查找句柄并把四种修改统一转成 `Assets::get_mut`；遇到不支持的格式或找不到的资产直接返回明确错误，不强行修改。
  - `remote/edit/assets.rs`（105 行）：薄协议层，把 JSON 解析成 `MutateAsset` 并翻译错误码；以后 egui 界面可以直接调用 `asset_ops.rs`，不用绕道远程协议。
- **扩展五个既有文件（上传编排与 GPU 缓存，每处改动集中）**：
  - `driver/upload.rs`（净增约 80 行）：放宽去重检查为“查无或失效”；提交成功后按需调用 `commit` / `replace` 或 `publish` / `swap_commit`；每帧开头清理旧图延迟回收队列；成功后清除失效标记。原有的转换、排批和合批逻辑原封不动。
  - `render/resident/assets/pool.rs`（+25 行）：新增 `MeshPool::replace` 切换条目并返回旧区间，不原地覆写旧显存，省去额外同步。
  - `render/resident/assets/images.rs`（+40 行）：新增 `ImageCache::swap_commit`（旧图进延迟回收队列而不是直接释放）和 `drain_graveyard`（等待双条件后销毁）。
  - `render/resident/tables/bindless_texture_table.rs`（+57 行）：完善 `publish` 分配新纹理槽与 `retire` 延迟回收旧槽，保证旧槽不会被提前复用。
  - `scene/mechanism/assets/ledger.rs`（+14 行）：增加 `mark_dirty` 入口和四个事件统计字段，原有行结构和 4.1 发现系统不变。
- **插件注册与工具接线**：在 `main.rs`、`lib.rs`、`remote.rs`、`scene/mod.rs` 注册插件和模块（约 20 行），在 `remote/edit/objects.rs` 的统计接口里补充 `asset_events` 读数，并在 `tools/brp.py` 增加 25 行 `mutate` 子命令。
