# 间接绘制闭环流程：从实例登记表到一次绘制提交

这篇文档讲清楚 5.3 阶段是怎么打通 GPU 驱动最后一步的：在已经有了三张常驻表（5.1）和 GPU 视锥剔除（5.2）之后，怎样让 GPU 自己拼出绘制命令数组，让 CPU 从“每帧录 N 条绘制命令”缩成“每帧只发 1 次间接绘制提交”，同时彻底取消逐物体的推送常量。验收数据与测试结果见 [施工记录](5.3.1-5.3.5-indirect闭环施工记录：能力闸门、命令组装与图形消费.md)，外部边界约定见 [边界与归属篇](indirect闭环的边界与归属：API能力、dispatch驱动与布局契约.md)。

**核心判断：通过新增“在场列表环”和“纯显存绘制命令环”，让第二个计算着色器把存活物体和可见标记拼成标准 20 B 间接绘制命令，主场景的绘制调用数从此恒定为 1，逐 draw 的推送常量也正式归零。**

> 历史演进说明：5.3 落地时，可见标记环（`b3`）仍位于 `HOST_VISIBLE` 内存；后续重构中已将 `b3` 连同遮挡标记（`b6`）和细节层次档位（`b8`）迁入 `DEVICE_LOCAL` 纯显存。另外，5.3 涉及的几个主文件在后续模块化重构中已拆进子目录，下表一并标出现行路径。

## 一、新增与改动的模块分工

| 5.3 时期路径 | 现行路径 | 职责 |
|---|---|---|
| `shaders/gpu_driven/build_indirect.wgsl` | 同路径 | 命令组装计算着色器：遍历本帧在场物体，读对象表的网格索引范围和剔除标记，拼出 20 B 的 `VkDrawIndexedIndirectCommand`（不可见则 `instanceCount = 0`，`firstInstance = 实例槽号`） |
| `src/render/passes/visibility/indirect.rs` | `passes/indirect.rs` + `config/indirect.rs` | 管理命令组装管线（`IndirectPass`，绑 set2 单集 + 4 B 数量推送）、录制派发与屏障、维护统计快照 `IndirectStats`，以及校验 `maxDrawIndirectCount` 硬件上限 |
| `src/remote/features/draw.rs` | `src/remote/features/draw_stats.rs` | 提供 BRP 接口 `ash_renderer/draw_stats`，查询本帧绘制调用数、总命令条数和被剔除（零实例）条数 |
| `shaders/scene/gbuffer/gbuffer_write.wgsl`（及透明前向着色器） | 同路径 | 顶点着色器取消推送常量，改用 `@builtin(instance_index)` 接收由 `firstInstance` 传入的实例槽号 |
| `src/render/resident/tables/instance_table.rs` | 同路径 | 新增在场环（`b4`，`HOST_VISIBLE`）和命令环（`b5`，`DEVICE_LOCAL`，新角色 `IndirectCommands`） |
| `src/driver/host/frame.rs` + `src/render/frame/record.rs` | `driver/render_loop/` + `render/frame/record_frame.rs` | 删掉逐物体循环录制的旧代码，改成主渲染前跑命令组装，进入主渲染后只录一次 `cmd_draw_indexed_indirect` |

## 二、一帧里的六份核心数据关系

把 5.1、5.2、5.3 的全部缓冲摆在一起，整帧的静态数据流向一目了然：

```text
CPU 侧：实例登记表 InstanceLedger
  └─ drawlist::assemble_update ──> 可绘制列表 { slots, materials, pending_rows }
       │                           （slots 只收存活且网格/材质都已就绪的槽号）
       ├─> 在场环 presence_rings[帧槽]（HOST_VISIBLE，每帧全量重写） ── set2 b4
       ├─> 模型环 / 材质环（5.1 机制不变）                            ── set2 b1 / b2
       └─> IndirectStats（远程与面板统计快照）

GPU 侧其余缓冲：
  对象表 object_buffer（DEVICE_LOCAL，48 B/槽，只写一次）             ── set2 b0
  标记环 mark_rings[帧槽]（5.2/5.3 为 HOST_VISIBLE，现役 DEVICE_LOCAL）── set2 b3
  命令环 command_rings[帧槽]（DEVICE_LOCAL，角色 IndirectCommands）    ── set2 b5
```

按更新方式看，新增的这两份缓冲都属于**每帧全量覆写**：在场环由 CPU 按当前可绘物体数整段重写，命令环由 GPU 计算着色器按在场数量整段重写。它们都没有槽位分配与回收的概念，也不进实例登记表，生命周期只活在当前帧槽里。

## 三、一帧的完整执行顺序（`draw_frame`）

1. **`wait_for_slot`**：等本帧槽上一轮提交的 fence 返回，确保接下来对本帧槽各 `HOST_VISIBLE` 缓冲的 CPU 写入绝对安全。
2. **枚举在场物体（`assemble`）**：遍历实例登记表，筛出当前存活且网格、材质均已就绪的实例槽号列表 `slots`。还没上传完的暂缓物体不会放进来。
3. **写 CPU 侧环形缓冲**：增量写模型环、全量写材质环，并把本帧的 `slots` 数组全量写进**在场环（`b4`）**。
4. **准备视锥剔除**：和 5.2 一样，开关打开则准备六个平面的 112 B 推送常量与派发组数；关闭则把标记环填成全 1。
5. **准备间接绘制组装**：调用 `indirect_pass.draw(slots.len())` 校验硬件上限，打包 4 B 的在场总数并算出派发组数，同时刷新统计快照（记录总命令数、绘制调用数，以及不可见条目数 `总数 − 可见数`）。
6. **录制渲染前的两个计算阶段（`record_frame`）**：
   - 先派发视锥剔除计算着色器（写 `b3`） → 插入**屏障 A**（`SHADER_WRITE → SHADER_READ`，涵盖 `VERTEX | COMPUTE`），保证标记已经落妥。
   - 再派发 `build_indirect` 计算着色器（读 `b0` 对象表、`b3` 标记、`b4` 在场环，往 `b5` 命令环写 20 B 绘制命令） → 插入**屏障 B**（`SHADER_WRITE → INDIRECT_COMMAND_READ`，目标阶段为 `DRAW_INDIRECT`），保证命令数组对硬件命令解析器可见。
7. **主渲染阶段（一次提交画完整个场景）**：
   - 如果在场数量 `count > 0`：绑定图形管线、set0 / set1 / set2 以及顶点/索引池，只录**一条** `cmd_draw_indexed_indirect(命令环, offset = 0, draw_count = count, stride = 20)`。
   - 如果 `count == 0`（空场景）：直接跳过主场景绘制。
   - GPU 硬件按条消费这 `count` 条命令：凡是 `instanceCount == 0` 的条目直接跳过，不做任何顶点着色；`instanceCount == 1` 的条目则把命令里的 `firstInstance` 填进顶点着色器的 `@builtin(instance_index)`，着色器用它直接去查对象表和模型环。
8. **后续收尾**：叠加调试界面（egui 自己带推送和管线，不受影响）、提交图形队列（等待换屏信号量和上传票据）、呈现上屏并切换到下一个帧槽。

## 四、四条数据依赖怎么靠同步闭合

这一整帧里有四个跨阶段的读写交接点，每一处都有明确且不多余的同步手段：

| 写入方 | 读取方 | 同步保障 |
|---|---|---|
| CPU 写在场环、模型环、材质环（以及 5.2/5.3 关剔除时写标记环） | 本帧计算着色器与图形管线 | `wait_for_slot` 的帧槽 fence（CPU 直接映射写不受 barrier 管，靠帧槽隔离 + fence 保证时机） |
| 视锥剔除计算着色器写标记环 | 命令组装计算着色器读标记环 | **屏障 A**（5.2 提前预留，`SHADER_WRITE → SHADER_READ`） |
| 传输队列拷贝写入对象表 | 命令组装与顶点着色器读对象表 | 图形提交等待上传票据（`ALL_COMMANDS` 级别，5.1 既有规则） |
| 命令组装计算着色器写命令环 | `cmd_draw_indexed_indirect` 读命令环 | **屏障 B**（5.3 新增，必须开到 `DRAW_INDIRECT` 阶段与 `INDIRECT_COMMAND_READ` 访问权限） |

尤其要注意**屏障 B**：消费命令环的不是顶点着色器，而是硬件里专门解析间接绘制参数的固定功能单元（`DRAW_INDIRECT` 阶段）。如果把目标阶段错写成 `VERTEX_SHADER`，验证层会立刻报同步错误，某些显卡上还会读到未写完的脏命令。

## 五、稳态表现与异常边界

- **稳态开销**：当场景静止不动时，零上传、零模型环写入；每帧固定工作量是遍历登记表收集在场槽、重写在场环与材质环、两次计算派发、以及 **1 次间接绘制提交**（空场 0 次）。
- **暂缓加载的物体**：网格或贴图还没上传完的物体不会进入在场环，天然不画；等下一帧资产就绪后自动进入在场环并正常显示，GPU 侧零特殊分支。
- **已删除的物体**：从登记表移除后立刻不再进入在场环，也就不会生成对应的绘制命令，彻底杜绝已删物体残留画面，不需要给旧槽额外打补丁。
- **超出硬件上限**：如果在场物体数超过显卡支持的 `maxDrawIndirectCount`，在准备阶段直接显式报错退出，绝不悄悄截断少画物体。
- **统一错误处理**：写缓冲、准备派发或录命令任何一步出错，都通过统一错误通道优雅退出，不吞错也不强行带病渲染。

## 六、5.3 历史代码改动统计

5.3 共 16 个修改文件、4 个新增文件（`src/` 净增 345 行、删 147 行，不含文档），按提交分组如下：

| 提交分组 | 涉及文件（括号为现行位置） | 核心改动 |
|---|---|---|
| 能力校验闸门 | `render/core/device/context.rs`（现 `context/`，+27） | 首次启用 Vulkan 基础特性：查询显卡支持 → 校验必须支持 `multi_draw_indirect` → 创建设备时显式启用 → 打日志记明 `maxDrawIndirectCount`；开放 `Context::limits()` |
| 新增双环 | `memory/role.rs`（现 `buffer_role.rs`，+18）、`instance_table.rs`（+123/−58） | 新增 `BufferRole::IndirectCommands`（`STORAGE | INDIRECT_BUFFER`、`DEVICE_LOCAL`）；新增在场环 `b4`、命令环 `b5` 与尺寸常量 |
| 命令组装 pass | `passes/visibility/indirect.rs`（现 `passes/indirect.rs` + `config/indirect.rs`，新 264 行）、`shaders/gpu_driven/build_indirect.wgsl`（新） | 实现 `IndirectPass`、派发与屏障 B 录制、`IndirectStats` 及 2 个单元测试；着色器逐在场条目填 5 个命令字段 |
| 消费端替换 | `driver/host/frame.rs` + `record.rs`（现 `driver/render_loop/` + `record_frame.rs`）、`render/core/pipeline/`、`gbuffer_write.wgsl` | 删掉逐物体绘制循环和 4 B 图形推送常量；改成单次 `cmd_draw_indexed_indirect`；顶点着色器改用 `@builtin(instance_index)` |
| 宿主接线 | `drawlist.rs`（现 `driver/drawlist/`）、`frame.rs`、`init.rs`（现 `vulkan_lifecycle.rs`） | `DrawCall` 列表简化为纯 `slots` 槽号列表并写入在场环；接入 `IndirectPass` 生命周期与统计刷新 |
| 面板与远程 | `overlay/tool_window/`、`remote/features/draw.rs`（现 `draw_stats.rs`）、`remote/edit/objects.rs`、`tools/brp.py` | 调试面板显示间接绘制计数；新增 BRP `draw_stats`；将 `push_bytes_per_draw` 统计值从 4 改为 0 |

## 七、与前后阶段的衔接

5.2 产出的是“还没被图形管线用上的可见标记环”，5.3 正式让它有了第一个真实消费者，并把绘制调用数压到恒定为 1。紧接着进入 5.4（常驻大场景组织）时，新问题自然浮出水面：当物体扩到几万、十万个之后，CPU 侧每帧遍历登记表写全量在场环的线性开销有多大，以及按空间分块增删物体时命令数组如何变化——这正是 5.4 与 5.5 压测要实测回答的问题。
