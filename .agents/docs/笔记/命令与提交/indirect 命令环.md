# 间接绘制与命令环：CPU 给出条数上限，GPU 决定实际画几个

做 GPU 驱动渲染时，很容易遇到一个看起来自相矛盾的问题：视锥剔除和遮挡剔除都是在 GPU 上跑的，CPU 为了不卡顿也不会把剔除结果读回来；既然 CPU 根本不知道这帧有几个物体可见，那录制 `vkCmdDrawIndexedIndirect`（间接索引绘制，把绘制参数放在显存缓冲里、GPU 执行时再读取）时，参数里为什么还要求 CPU 传入一个 `drawCount`？

秘密在于，命令数组的长度根本不随剔除结果变化。CPU 录下一条 `vkCmdDrawIndexedIndirect(cb, buffer, offset, drawCount = N, stride = 20)` 后，GPU 前端会从显存缓冲的偏移处开始，顺序读取 `N` 条、每条 20 字节的 `VkDrawIndexedIndirectCommand`。每一条到底画不画，全看命令里的 `instanceCount` 字段：可见的不透明实例写 `1`，被剔除或者属于透明层的写 `0`。整批读完之后，真正发生绘制的条数 `V = Σ(instanceCount > 0)` 只存在于显存里，CPU 从头到尾只知道上限 `N`。

**GPU 剔除只修改每条命令里的 `instanceCount`，不改变命令数组的总长度：条数上限 `N` 由 CPU 按在场实例数给出，真正画出来的条数 `V` 只留在显存里。**

## 1. 三个关键数字的分工：总条数 N 在 CPU，有效条数 V 只在显存

先看这条录制接口的签名：

```c
vkCmdDrawIndexedIndirect(cb, buffer, offset, drawCount /* = N */, stride /* = 20B */);
```

GPU 前端会顺序消费 `drawCount` 条 `VkDrawIndexedIndirectCommand`（包含 `indexCount`、`instanceCount`、`firstIndex`、`vertexOffset`、`firstInstance` 共 5 个 32 位整数，合计 20 字节）。三个关键数字各有归属：

| 含义 | Vulkan 对应位置 | 数值来源 | 谁掌握这个数 |
|---|---|---|---|
| 命令数组总长度 | `drawCount` 参数 | `N` = 当前在场可绘实例的数量 | **CPU**（直接来自 `InstanceLedger` 的组装视图，不需要从 GPU 回读） |
| 单条命令画几个实例 | 命令里的 `instanceCount` 字段 | 可见的不透明实例写 `1`，被剔除或透明实例写 `0` | **GPU**（由视锥剔除、Hi-Z 遮挡与 `build_indirect` 计算着色器现场写入） |
| 实际画出的有效条数 | `V = Σ(instanceCount > 0)` | 没有单独存储，隐含在命令数组里 | **仅 GPU**（CPU 只能通过异步诊断回读拿到滞后统计，绝不参与绘制决策） |

因为剔除结果只改 `instanceCount`，不缩减命令数组的长度，所以“`vkCmdDrawIndexedIndirect` 需要 CPU 给 `drawCount`”和“CPU 不知道剔除结果”并不冲突——API 要的是上限 `N`，不是实际绘制数 `V`。

不让 CPU 知道 `V` 是有意为之。一旦让 CPU 等 GPU 算完 `V` 再决定怎么录命令，CPU 就必须停下来等 GPU，多帧并发和 GPU 驱动的收益都会白费。工程里的统计回读（诊断拷贝）只用来在调试面板里展示数字，不参与“这帧画什么”的决策。

## 2. instanceCount 为 0 能省掉全部顶点处理和光栅化，只多付一点前端扫描

很多人会担心：被剔除的物体还留着一条 `instanceCount = 0` 的空命令，那剔除到底省了什么？把一条绘制命令在 GPU 里的工作拆成三段就清楚了：

| 阶段 | 具体工作 | `instanceCount = 0` 时的开销 |
|---|---|---|
| ① GPU 前端 | 从显存读入 20 字节命令、解析参数、准备发起绘制 | 照常支付（检查到 `instanceCount == 0` 立刻跳过，大约百纳秒一条） |
| ② 顶点处理 | 拉取索引和顶点数据、跑顶点着色器（VS）、组装三角形 | **零**（不会启动任何顶点着色器调用） |
| ③ 光栅化与片元着色 | 三角形光栅化、深度测试、跑片元着色器（FS） | **零**（根本没有三角形进入光栅化） |

也就是说，把 `instanceCount` 写成 `0`，省掉的是**整个几何阶段和像素阶段**，而不只是片元着色；额外付出的成本只有前端扫过一条 20 字节空命令的开销，加上剔除和组装计算着色器本身的开销。和硬件早期深度测试（early-Z）相比，early-Z 介入前顶点着色器和三角形装配都已经跑完了，只能省片元开销；而 Hi-Z 间接剔除能直接把整个几何阶段也归零。

## 3. 为什么一行实例对应一条命令，而不是按网格合批

在 `ash_renderer` 里，间接绘制的基本记录单位是单个物体实例，而不是按网格（mesh）合并后的大批量：

```text
1 个实体（ECS） = 对象表 1 行（槽号 slot） = 剔除标记 1 个 u32（4B） = 命令数组 1 条（instanceCount 为 0 或 1）
```

这样设计有四个直接原因：

- **剔除粒度与物体一致**：哪怕场景里有 100 根用同一个网格的桥墩，它们在对象表里也各占一个槽位，各自有独立的世界变换矩阵、剔除标记和命令项，Hi-Z 可以精确决定“挡住的 B 桥墩不画，A 和 C 桥墩照画”。
- **免去额外映射表**：`build_indirect` 把实例槽号直接写进命令的 `firstInstance` 字段。因为每条命令最多画 1 个实例，顶点着色器里读到的 `@builtin(instance_index)` 就直接等于 `firstInstance`，也就是实例槽号，拿它直接去对象表里下标取值即可，图形绘制阶段不需要任何推送常量（push constant）。
- **网格顶点数据仍然只存一份**：100 根桥墩的命令里，`firstIndex` 和 `vertexOffset` 指向的都是网格池（`MeshPool`）里的同一段索引和顶点数据。显存里共享同一份几何，重复的只是每条 20 字节的命令头。
- **不采用传统 `instanceCount > 1` 合批的原因**：如果把同一网格的所有实例打包成一条 `instanceCount = 100` 的命令，不配合额外的 GPU 压缩重建，整批实例只能同生共死，逐实例剔除的成果就用不上。

### 命令里的五个字段分别给谁用

一条间接命令被消费时，不同部分的数据分别由硬件前端和着色器各取所需：

| 数据内容 | 谁来消费 | 从哪里取 |
|---|---|---|
| 取哪段网格的索引和顶点 | **GPU 固定功能前端**（在着色器运行前） | 命令的 5 个字段直接定位已绑定的全局顶点池和索引池，完成索引读取、顶点抓取和图元装配 |
| 实例身份、世界变换矩阵、材质编号 | **顶点着色器（VS）** | 用 `instance_index`（即 `firstInstance` 槽号）直接读 `set2` 的对象表和模型环 |
| 贴图与采样器 | **片元着色器（FS）** | 先按 `material_index` 查材质环，再按记录里的槽位下标去 `set0` 的无绑定（bindless）大数组里采样 |
| 相机矩阵等整帧常量 | **所有着色器** | 直接读已绑定的 `set1` 帧常量缓冲（UBO，Uniform Buffer Object），无需按实例寻址 |
| 光源列表 | **片元着色器（FS）** | 按屏幕像素所在的分簇格子（tile + 深度切片）查询光源分簇表，和具体实例无关 |

一句话总结：间接命令数组只负责回答两件事——“这个实例是几号槽”以及“它的顶点和索引在池子里的哪一段”；其余所有逐实例差异都放在常驻表里，由着色器顺着编号自己查，命令本身和着色器绑定都不需要反复切换。

## 4. CPU 只发布原始数据行，GPU 分两步组装并消费命令

命令里的五个字段，没有一个是 CPU 在录制阶段写进命令缓冲的。CPU 只负责把原始数据表更新到显存，然后录下一条“去读那块命令缓冲，一共 `N` 条，每条 20 字节”的绘制命令；真正把五个字段拼出来的，是 GPU 的计算着色器。

整条数据流分成清晰的上下两半：

```text
CPU 侧准备（帧首或数据变化时更新到显存）
  在场环：当前所有可绘实例的槽号列表（write_presence_ring）
  LOD 变体表环：每个槽位各 LOD 档位的 (first_index, index_count, vertex_base)
  对象表 / 模型环 / 材质环：包围盒、世界矩阵、基准网格引脚、材质槽位

GPU 侧计算与绘制
  视锥剔除 + Hi-Z 遮挡 → 写出剔除标记 marks（纯显存缓冲，只有 GPU 知道）
  LOD 选档 → 写出档位环 lod_levels
        ▼
阶段一（组装）  build_indirect 计算着色器：读在场环 × marks × 对象表/材质环/LOD 表 → 写出命令数组
        │  交接屏障（Handoff::IndirectCommandRead：COMPUTE 写 → DRAW_INDIRECT 读）
阶段二（执行）  图形前端按命令数组逐条消费：
        firstInstance → 查对象表和模型环；firstIndex/vertexOffset → 抓顶点和索引池；bindless 下标 → 采贴图
```

可以看到，CPU 全程只干两件事：把最新数据行放进显存表，再录下一条指向命令数组的间接绘制指令。**录制期只给缓冲位置和上限，执行期才现取内容**，这就是间接绘制的全部核心。

在工程实现里，我们特意把 `build_indirect` 做成一个独立的计算 pass，而没有塞进 `cull`（剔除）着色器顺手一起写，原因有三点：

1. **职责清晰**：`cull` 只管判断可见性，`build_indirect` 只管按在场列表、可见标记、材质透明属性和 LOD 档位拼出最终命令（与 Bevy 上游拆成两步的思路一致）。
2. **功能开关独立**：视锥剔除可以随时在调试界面关闭做 A/B 对比——关闭时根本不派发 `cull`，改为 GPU 侧用 `cmd_fill_buffer`（`VisibilityRingOps::record_fill_marks`）直接把 `DEVICE_LOCAL` 的标记缓冲全填成 `1`；但命令组装每帧都必须运行，拆开后两个着色器都不需要混入彼此的开关逻辑。
3. **管线布局稳定**：保持 `cull` 和 `build_indirect` 各自干净的绑定契约，后续加减 LOD 或缺口统计字段时互不牵连。付出的代价只是一次额外的轻量级 `dispatch` 和多读一遍标记缓冲。

还要特别注意命令组装之后那道屏障的写法：**间接命令数组的读者不是任何着色器阶段，而是 GPU 的命令读取前端**。因此，这道交接屏障（`Handoff::IndirectCommandRead`，定义在 `ash_renderer/src/render/core/record/compute.rs`）的目标阶段必须写 `DRAW_INDIRECT`，目标访问必须写 `INDIRECT_COMMAND_READ`，而不能按常规习惯写成 `VERTEX_SHADER`。它和上游剔除/遮挡之后那道 `COMPUTE_SHADER` 交接屏障（`Handoff::ComputeReadWrite` / `Handoff::ComputeRead`）首尾相连，把整条 GPU 驱动链路串起来。

## 5. 什么时候才需要升级到 vkCmdDrawIndexedIndirectCount

既然 `vkCmdDrawIndexedIndirect` 把“每条画不画”延后到了 GPU 执行期，自然可以再往前推一步：在 `build_indirect` 里用原子操作把可见命令紧凑排到数组前面，再把实际有效条数写进一块 `countBuffer`，最后用 `vkCmdDrawIndexedIndirectCount` 让 GPU 执行期现读实际条数（CPU 只提供一个硬上限 `maxDrawCount`）。

要不要走这一步，看的是**空命令占的比例值不值得付出原子压缩的代价**：

- **何时不升级**：如果命令上限本来就是 CPU 现成掌握的在场实例数 `N`，且规模在万级以内，前端跳过 `instanceCount = 0` 的空命令极快，就不必额外增加原子写争用、计数缓冲清零与屏障维护。`ash_renderer` 的**主场景 G-buffer 绘制**正是基于这个判断，继续使用普通的 `cmd_draw_indexed_indirect`（代码见 `ash_renderer/src/render/passes/gbuffer/passes/frame_draw.rs`）。
- **何时值得升级**：一旦场景实例翻倍，或者像多级联阴影那样需要把每个实例乘以 4 个级联，绝大多数级联里大部分物体都不在视锥内，空命令成了前端扫描的大头，升级压缩就很划算。实际上，`ash_renderer` 的**阴影深度绘制**（`ash_renderer/src/render/passes/shadow/passes/depth_pass.rs` 与 `cull_build.rs`）在紧凑模式下就已经启用了 `cmd_draw_indexed_indirect_count`，把每个级联真正需要投影的物体原子压缩后再画。

两处一对照，就能看到同一条架构原则在不同负载下的不同选择：省下来的前端扫描成本明显高于压缩和同步成本时，才上 `IndirectCount`。

## 6. vkCmdDrawIndexedIndirect 的接口和 20 字节固定布局

回顾一下接口本身的参数约束：

```c
void vkCmdDrawIndexedIndirect(
    VkCommandBuffer cb,
    VkBuffer        buffer,    // 创建时必须带 INDIRECT_BUFFER 用途标志
    VkDeviceSize    offset,    // 必须按 4 字节对齐
    uint32_t        drawCount, // 总条数 N，录制期确定的常量（> 1 需启用 multiDrawIndirect 特性）
    uint32_t        stride);   // 相邻两条命令的字节步长，须为 4 的倍数，允许大于 20 字节用于填充对齐
```

命令结构体 `VkDrawIndexedIndirectCommand` 由 Vulkan 规范固定死，没有版本号也没有额外头部，5 个 32 位整数严格排成 20 字节，这就是 CPU、计算着色器和显卡硬件前端之间共同遵守的二进制布局契约（ABI）：

```c
typedef struct VkDrawIndexedIndirectCommand {
    uint32_t indexCount;    // 偏移 0B：本条要画多少个索引（本工程取自选中 LOD 档位的 index_count）
    uint32_t instanceCount; // 偏移 4B：画几个实例（本工程只写 0 或 1：可见不透明写 1，被剔除或透明写 0）
    uint32_t firstIndex;    // 偏移 8B：全局索引池里的起始索引下标
    int32_t  vertexOffset;  // 偏移 12B：全局顶点池里的基准顶点偏移（注意这是有符号整数，负值也合法）
    uint32_t firstInstance; // 偏移 16B：起始实例编号（本工程直接存实例槽号，顶点着色器拿它去读对象表）
} VkDrawIndexedIndirectCommand;
```

这五个字段，正好对应传统 `vkCmdDrawIndexed` 的全部实参。一次间接绘制批次内，管线、描述符集、全局顶点和索引池只绑定一次并作用于全部 `N` 条命令，这五个字段是每条命令之间唯一允许变化的变量。

顺带一提，Vulkan 里的同族间接结构体各自固定、不能混用：

- 非索引绘制：`VkDrawIndirectCommand`（4 个 `u32`，16 字节）；
- 间接计算派发：`VkDispatchIndirectCommand`（3 个 `u32`，12 字节，配合 `vkCmdDispatchIndirect`）；
- `vkCmdDrawIndexedIndirectCount` 依然沿用上面同一个 20 字节结构体，只是把条数改从 `countBuffer` 里读；真正能把切换管线、推送常量也交给 GPU 生成的是 `VK_EXT_device_generated_commands`（DGC），属于另一套更重的扩展体系。

## 7. 和 Unity 间接绘制的本质差别：命令流 vs 单个网格的参数表

很多从 Unity 转学 Vulkan 的同学会觉得“Unity 里也有 `DrawMeshInstancedIndirect`，不就是把 5 个整数放进 Buffer 里吗？”表面上两个 Buffer 的字段顺序几乎一模一样，但底层语义完全不同：

- **旧接口 `Graphics.DrawMeshInstancedIndirect`（已标记过时）**：传入的 `bufferWithArgs` 确实存着 5 个整数，顺序和 `VkDrawIndexedIndirectCommand` 一致（采用 D3D 命名）。但每一次调用仍然绑定了**一个由 C# 指定的固定 `Mesh` 和 `Material`**，Buffer 只给这一次绘制提供数量和偏移参数；整批包围盒 `bounds` 也由 CPU 传入，Unity 不会对批内实例再做逐个剔除。
- **现代接口 `Graphics.RenderMeshIndirect`**：通过 `GraphicsBuffer.IndirectDrawIndexedArgs` 结构体（Unity 文档特别提醒布局可能随图形后端变化，必须用结构体而不能手填原始 `int`）支持单次调用执行 `commandCount` 条命令，但它本质上依然是“**把同一个 `Mesh` 画很多次**”，网格和材质身份依然握在 CPU 调用参数里。
- **核心差异**：在 Vulkan 里，配合全局顶点池和索引池，indirect 缓冲是一条真正的**多网格命令流**——每一条命令通过不同的 `firstIndex` 和 `vertexOffset` 指向池子里的不同网格，通过 `firstInstance` 指向自己的对象和材质记录，单次 `vkCmdDrawIndexedIndirect` 就能画完场景里所有不同网格、不同材质的物体。而在 Unity 里，indirect 缓冲只是**给某个指定网格准备的参数表**——画哪个网格、用哪个材质仍由 C# 每次调用声明，所以绘制调用次数还是会随着网格或材质种类增加。
- **相似之处**：两者在“按实例取变换参数”这件事上思路是一致的——Unity 着色器靠 `unity_InstanceID` 去查自建的 `StructuredBuffer`，`ash_renderer` 靠 `firstInstance`（即 `instance_index`）去查常驻对象表，都是由 GPU 自己查表，不让 CPU 逐个提交。

一句话区分：**Vulkan 可以把“画哪个网格、用哪份数据、画几个”全都放进显存命令流里；Unity 默认把“画哪个网格和材质”留在 C# 参数里，显存缓冲只放数量和偏移。**

## 涉及源码与参考

- `ash_renderer/shaders/common/mesh.wgsl`：消费端查表逻辑，`mesh_vertex` 按 `instance_index` 读对象表和模型环，`sample_surface` 按材质记录查无绑定贴图大数组
- `ash_renderer/shaders/gpu_driven/build_indirect.wgsl`：`instanceCount` 的三态判定（可见不透明 / 透明 / 被剔除）以及 20 字节命令组装
- `ash_renderer/src/render/passes/gbuffer/passes/frame_draw.rs`：主场景 G-buffer 调用 `cmd_draw_indexed_indirect`（由 `ash_renderer/src/render/frame/record_frame.rs` 编排）
- `ash_renderer/src/driver/render_loop/scene_stage.rs`：`indirect_count = assembly.slots.len() as u32`（`N` 的来源）
- `ash_renderer/src/driver/drawlist/instance_rings.rs`：`write_presence_ring`、`write_lod_table_ring` 发布 CPU 侧原始数据行（`pack_lod_entry` 定义在 `ash_renderer/src/render/resident/tables/instance_records.rs`）
- `ash_renderer/src/render/passes/visibility/passes/indirect.rs`：`IndirectPass` 与 `IndirectDraw`（检查 `maxDrawIndirectCount` 硬上限、录制 `Handoff::IndirectCommandRead` 屏障）
- `ash_renderer/src/render/passes/shadow/passes/depth_pass.rs` 与 `cull_build.rs`：阴影紧凑模式下 `cmd_draw_indexed_indirect_count` 的实际应用
- `ash_renderer/src/render/resident/tables/instance_table.rs`：实例表、命令环与 `VisibilityRingOps` 的缓冲角色定义
- `ash_renderer/src/render/core/record/compute.rs`：`Handoff::IndirectCommandRead` 屏障定义
- Vulkan 1.3 规范 `VkDrawIndexedIndirectCommand`；Unity 官方文档 `Graphics.DrawMeshInstancedIndirect` 与 `Graphics.RenderMeshIndirect`
- 姊妹篇：[GPU-Driven 本质](../可见性与GPU驱动/GPU-Driven%20本质.md)（逐对象决策移到 GPU 执行期的完整分工）、[为什么没有全上 GPU 驱动](../可见性与GPU驱动/为什么没有全上%20GPU%20驱动.md)（为什么诊断读数不参与绘制决策）、6.1 段《遮挡剔除的成本、覆盖与粒度》与《Hi-Z 遮挡原理》
