# GpuBuffer：契约、用法与 frenderer 三分法对照

在写完 3.2.2.1 的底层缓冲封装之后，很容易冒出三个设计问题：我们的 `GpuBuffer` 和参考项目 `frenderer` 里的 `ROBuffer / RWBuffer / MRWBuffer` 三分法有什么区别？bindless（无绑定）渲染对缓冲本身提出了什么要求？带 `HOST_VISIBLE`（CPU 可见）的内存以后到底还要不要用？**一句话讲清定位：`GpuBuffer` 不是负责切分显存空间的内存池，而是一个把“建缓冲、选内存、绑定、持久化映射与缓存刷新”全部打包好的底层安全载体——我们用“缓冲角色（`BufferRole`）+ 运行时硬件属性判断”替代了 `frenderer` 的类型三分法，覆盖的能力完全等价，但更贴近真实硬件事实。**

> 说明：本文记录步骤 3.2.2.1（[内存契约施工记录](3.2.2.1-内存契约：memory type、usage、绑定与对齐.md)）完成后的设计对照，当时代码位于 `ash_renderer/src/vulkan/resources.rs`（验证用的 `examples/memory_probe.rs` 探针已退役），重构后的现行目录见《[代码阅读路线](../../../docs/阅读路线/README.md)》。

## 一、`GpuBuffer` 是什么：底层安全载体，不是内存池

在 Vulkan 里创建一个真正能用的缓冲，必须严格走完一串步骤：创建 `VkBuffer` → 查询它的内存需求三元组（大小、对齐、支持的类型掩码）→ 调用 `find_type` 选出合适的内存类型 → 严格按 `requirements.size` 分配设备内存 → 从偏移 0 处绑定到缓冲；如果选中的内存 CPU 可见，再顺手做一次长期映射（persistent map）。

`GpuBuffer` 做的就是把这一整套易错流程打包成一个安全类型。它**不负责**子区间切分、按资产去重或者容量扩容——那些是上层显存池（3.2.2.2 与 3.2.2.3）的职责。

### 日常用法速查

```rust
use ash_renderer::vulkan::{BufferRole, GpuBuffer, MemoryContract, align_up};

// 启动时一次性查完显卡的内存类型、堆信息与 nonCoherentAtomSize，之后长期复用
let contract = unsafe { MemoryContract::new(&ctx.instance, ctx.physical_device) };

// 按角色创建缓冲：用途标志与内存属性由角色表统一决定，调用处不用反复手写
let staging  = GpuBuffer::create(&ctx.device, &contract, batch_bytes, BufferRole::Staging)?;
let pool     = GpuBuffer::create(&ctx.device, &contract, pool_size,  BufferRole::DevicePool)?;
let readback = GpuBuffer::create(&ctx.device, &contract, pool_size,  BufferRole::Readback)?;

// CPU 写入：越界直接返回 Err；如果内存不是自动一致的，内部自动按 atom 对齐刷新缓存
staging.write(0, &mesh_bytes)?;
// CPU 回读：如果不是自动一致的，内部先做缓存失效再拷出数据（仅用于测试验收）
readback.read(region_offset, &mut out)?;
// 调试查询：核对实际选中的内存类型、是否自动一致以及真实分配大小
(staging.memory_type(), staging.host_coherent(), staging.allocation_size());

// 销毁前提：Drop 不会替你等 GPU，必须先靠票据或 fence 确认 GPU 彻底用完后再 drop
drop(readback);
drop(pool);
drop(staging);
```

使用 `GpuBuffer` 只需记住三条铁律：

1. **绝不越界**：读写只认字节偏移和长度，只要越界就返回 `Err`，不会发生未定义内存破坏。
2. **缓存刷新由内部兜底**：`write` 和 `read` 自己判断是否需要 flush（刷新）或 invalidate（失效），彻底关掉“以为解除映射会自动刷缓存”的隐患。
3. **销毁前自己保证 GPU 已完工**：`GpuBuffer` 内部不做任何 GPU 等待，同步安全统一由提交侧的完成票据来裁决。

## 二、与 `frenderer` 三分法的对照：换了分类轴，能力等价

`frenderer`（`modules/render/vulkan/src/buffer/`）在底层 `RenderBuffer` 之上，按 CPU 怎么读写拆出了三个独立类型；而我们按缓冲在管线里的角色拆分，再结合运行时的硬件属性决定要不要手动刷缓存：

| `frenderer` 的设计 | `ash_renderer` 的设计 | 对应关系与差异说明 |
|---|---|---|
| `RenderBuffer`（底层） | `GpuBuffer`（含选型、绑定与映射） | 底层骨架一致：完整使用内存需求、按准确字节分配、从偏移 0 绑定 |
| `ROBuffer`（纯显存，GPU 专用） | `BufferRole::DevicePool` | 对应同一类显存缓冲；顺序分配与资产去重交给上层池 |
| `RWBuffer`（CPU 可见且自动一致，长期映射） | `BufferRole::Staging` | 内存属性要求相同，但用途收窄为纯 `TRANSFER_SRC`，不混入 UBO/Storage 用途 |
| `MRWBuffer`（CPU 可见但不自动一致，需手动刷新） | `GpuBuffer` 内部的非 coherent 运行时分支 | 不单设类型：根据运行时 `host_coherent()` 决定是否执行 flush / invalidate，刷新范围严格按硬件的 `nonCoherentAtomSize` 对齐 |
| 类型化包装（`Vec<T>` 视图、`PhantomData` 等） | 暂留白，需要时叠在上面 | 等 3.5 每帧 UBO 需要时再在 `GpuBuffer` 之上叠一层，不让业务包装直接持有裸 Vulkan 句柄 |

之所以不把 `RWBuffer` 和 `MRWBuffer` 拆成两个类型，有两个很现实的原因：

- **在大多数独显上，拆成两个类型其实是假选择**：实测本机 RTX 2060，所有三个 CPU 可见的内存类型全部自带 `HOST_COHERENT`。`frenderer` 按顺序找第一个带 `HOST_VISIBLE` 的类型，结果它的 `MRWBuffer` 在这张卡上拿到的照样是自动一致内存，手写的 flush 代码其实在空转。类型二分表达的是“程序员的设想”，运行时分支表达的才是“显卡的真实属性”。
- **按分值选型能拿到实打实的性能收益**：我们的 `find_type` 先用必需标志做一票否决，再用优先标志打分。以 `Readback` 为例，靠 `HOST_CACHED` 加分精准选中了带 CPU 缓存的类型 4；而简单的“首匹配”法在 RTX 2060 上永远停在类型 3，白白丢掉 CPU 读缓存——这种纯性能退化验证层根本不会提醒你。

当然，这套做法也有两点代价，这里如实记下来：

- **调用处一眼看不出同步细节**：看到 `MRWBuffer` 的名字你就知道它需要手动刷新，而我们把细节藏进了角色名和启动日志里。
- **暂时缺少强类型元素视图**：等 3.5 引入每帧 UBO 时，直接新增一个角色（如 `PerFrameUbo`：要求 `HOST_VISIBLE`，复用前受票据保护）并在 `GpuBuffer` 之上包一层类型化视图即可，不用推倒重做底层。

## 三、bindless 渲染对 `GpuBuffer` 提出了哪些要求

在步骤 3 阶段，bindless 改变的是贴图与采样器的读取方式（set 0 常驻贴图表 + 通过 push constant 传绘制参数），顶点和索引缓冲在 3.4 依然走传统的 `vkCmdBindVertexBuffers`，并不放进描述符表。

因此 `GpuBuffer` 在内存标志上并没有为 bindless 额外加位——相反，我们刻意**不提前打开** `STORAGE_BUFFER` 和 `SHADER_DEVICE_ADDRESS`。等步骤 5 真正需要 GPU 驱动渲染参数表时，再按需显式开启对应用途位；同样，32 字节交错顶点结构体也不会未经对齐验证就直接当作 WGSL storage 结构体去用。

真正从 bindless 传导下来的要求全在**稳定性与生命周期**上，一共三条：

1. **显存地址稳定常驻**：`DevicePool` 固定声明 `TRANSFER_DST`（支持传输队列异步写入，不卡图形队列）和 `TRANSFER_SRC`（支持 3.2.2.3 池满时把数据搬进更大的新池）。
2. **严格的销毁前提**：不能在 GPU 还在读旧缓冲的时候把它销毁（这和 bindless 不能覆盖在飞贴图槽位是同一条规矩）。所以 `GpuBuffer::drop` 不等待 GPU，销毁时机完全由上层的票据与退出排空流程保证。
3. **传完再用的低开销搬运**：staging 保持长期映射、`write()` 内建刷新，让 3.2.4 能把一整帧新增的网格和贴图打包成一次提交，不用每次上传都反复映射和解除映射。

以后只要出现新的缓冲用途，直接在 `BufferRole` 枚举里加新角色，不改动已有三个角色的定义。

## 四、CPU 可见缓冲（Host Buffer）在整条管线里到底干什么

步骤 3.2 跑通后，模型数据从 CPU 进入 GPU 的完整路径如下：

```text
Assets<Mesh>（CPU） → PostUpdate 采集场景清单 → Last 阶段检查显存缓存
  → 未进显存的网格字节写入 staging（CPU 可见缓冲）
  → 合并为一次 transfer 队列提交：staging → DEVICE_LOCAL 显存池
  → 提交完成时推进 timeline 完成票据
  → 同帧图形队列提交：先等待票据号，再从显存池读取顶点绘制
```

在这条路上，CPU 可见内存扮演了两个非常克制的角色：

- **`Staging`（上传中转站）**：独立显卡上的 `DEVICE_LOCAL` 显存（类型 1）不带 `HOST_VISIBLE`，CPU 物理上写不到，必须先写到 CPU 可见的 staging，再让 GPU 自己拷贝。`write()` 末尾自带缓存刷新，避免非 coherent 硬件上出现“提交了却传过去一堆旧数据”的隐蔽 bug；传完后不销毁，等票据完成继续循环复用。
- **`Readback`（验收专用回读通道）**：既然 CPU 读不到显存池，3.2 验收想抽查显存里写进去的顶点和索引对不对，唯一办法就是把池里的数据拷贝回 `Readback`，等 fence 完成、做好缓存失效后逐字节比对。正式渲染路径完全不经过它。
- **为什么不干脆把显存池做成 `HOST_VISIBLE` 省掉拷贝**：独显上 CPU 可见的内存要么落在主板系统内存，要么落在只有 224 MiB 左右的 BAR 窗口（类型 5），渲染读写带宽完全不适合放主力静态模型。至于集成显卡，即便它的 `DEVICE_LOCAL` 恰好带 `HOST_VISIBLE`，走统一的角色表也能顺畅兼容，不需要业务代码针对显卡类型写分支。

对比 `frenderer` 的做法就能看出核心分歧：`frenderer` 把 `RWBuffer` 当作**长期存数据的容器**（每帧从宿主侧同步给 GPU），而我们把 CPU 可见缓冲降格为**只负责中转和回读的临时通道**，静态模型和贴图的正身永远常驻在显存池里、按资产句柄去重，绝不会因为每帧采集清单就重复上传。

## 五、“以后是不是永远不用 `HOST_VISIBLE`”——把三种场景拆开看

不能一概而论，把三种完全不同的用法拆开就清楚了：

| 使用场景 | 我们的态度 |
|---|---|
| 把 `HOST_VISIBLE` 当**中转/回读缓冲**（`Staging` / `Readback`） | 一直要用，是上传链路与验收回读的基础通道 |
| 把 `HOST_VISIBLE` 当**静态资产的长期存放容器**（渲染每帧直接从宿主侧读） | 刻意不用，静态模型与贴图全部常驻显存池 |
| 显存池（`DevicePool`）的内存选择 | 只要求 `DEVICE_LOCAL`；即便在核显上它恰好也带 `HOST_VISIBLE`，也绝不去映射它 |

除了中转和回读之外，还有一种数据**天生就适合直接住在 `HOST_VISIBLE` 里**——那就是步骤 3.5 引入的**每帧 UBO（set 1，存放相机矩阵和光照参数）**。这类数据体积很小、每一帧都要由 CPU 更新一次、GPU 只读一次，如果先写 staging 再拷进显存纯属多此一举。届时只需要新增第三个角色，同样用完成票据保护覆写时机（等上一帧 GPU 用完再写下一帧），而静态资产依然永不退回主机内存。

一句话记住这条原则：**永远不把 `HOST_VISIBLE` 当静态资产仓库，永远拿它当中转通道，也放心拿它装每帧轮换的小块动态参数。**

## 六、本文边界与后续延伸

本文只讲设计取舍与对照关系；具体的绑定规范条款（四个 VUID）、按 `nonCoherentAtomSize` 对齐舍入的细节以及硬件探针实测结果，都记录在《[3.2.2.1 内存契约施工记录](3.2.2.1-内存契约：memory type、usage、绑定与对齐.md)》中。后续的显存池（顺序分配 + 资产去重）和 3.5 每帧 UBO 都会直接复用这套 `GpuBuffer` 底座；如果将来要借鉴 `frenderer` 的类型化视图包装，需要注意规避它直接暴露 `Vec` 切片的写法，因为裸切片很难安全表达非 coherent 内存下的局部更新与刷新。
