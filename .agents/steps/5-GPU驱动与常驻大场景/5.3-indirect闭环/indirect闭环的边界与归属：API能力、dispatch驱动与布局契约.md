# 间接绘制闭环的边界与归属：Vulkan 给了什么、谁在驱动、布局谁说了算

看懂了单帧数据流（见 [流程导读](indirect闭环流程：从账本行到一次绘制提交的各级账面.md)）之后，还容易在三个概念边界上犯迷糊：Vulkan 到底帮我们做了多少事？命令组装计算着色器是由谁触发的？为什么有的结构体布局必须一字节不差地听 Vulkan 规范，有的却可以由我们自己随便定？这篇短文专门把这三个接口边界划清楚。

**核心判断：`vkCmdDrawIndexedIndirect` 本身只做一件事——把“读取绘制参数”的时刻从 CPU 录命令时推迟到 GPU 执行时；剔除、组装、筛选全是引擎自己的逻辑，而只有 Vulkan 硬件亲手解析的数据布局才由规范强制规定。**

## 一、Vulkan 到底给了什么：一个 API、一块缓冲、几条规则

从 Vulkan API 角度看，间接绘制其实只有一条调用外加一块显存缓冲：

```c
vkCmdDrawIndexedIndirect(buffer, offset, drawCount, stride);
```

它干的事情非常朴素：**当 GPU 执行到这条命令时**，硬件从 `buffer` 的 `offset` 位置起，每隔 `stride` 字节连读 `drawCount` 条 `VkDrawIndexedIndirectCommand`（每条 20 B），每一条都等价于执行一次普通的 `vkCmdDrawIndexed`。

仅此而已。Vulkan **不提供**视锥剔除，**不提供**命令组装，**不提供**空条目压缩，也**不提供**排序。所谓“GPU 自己决定画什么”，全都是我们引擎自己搭出来的三块积木：可见性计算（`cull.wgsl`）、命令组装（`build_indirect.wgsl`）以及在场物体列表（在场环）。Vulkan 只在最后消费端提供了一个入口。

那这个 API 的真正价值在哪？在于**把取参数的时机往后挪了**。

过去用 `vkCmdDrawIndexed` 时，CPU 录命令那一刻就必须把每个物体的参数填死；换成间接绘制后，CPU 录命令时完全不需要知道每个物体到底可不可见，只要告诉 GPU“命令我一会儿由计算着色器写在这块显存里，你执行到这里自己按条读”就行。CPU 从“每帧发 N 次绘制指令的指挥官”，退位成“每帧只发 1 次总指令的供数方”。

至于 Vulkan 要求配齐的其他东西——开启 `multi_draw_indirect` 特性位、检查 `maxDrawIndirectCount` 硬件上限、给缓冲挂上 `INDIRECT_BUFFER` 用途、插入 `DRAW_INDIRECT` 阶段和 `INDIRECT_COMMAND_READ` 访问掩码的屏障——全都只是**使用规则**，不是额外功能。哪怕某些显卡驱动宽容到没开特性位也能蒙混跑通，Vulkan 验证层也会当场报错；所以必须严格遵守“查支持 → 校验 → 显式启用”的纪律。

往更远看，现在的做法是按在场物体一对一展开命令数组，不可见的物体把 `instanceCount` 设为 0（GPU 遇到它会跳过顶点着色，但硬件还是要读一眼这 20 B）。等将来大场景里 90% 物体都被剔除、空条目多到拖慢命令解析时，就会自然升级到 `vkCmdDrawIndexedIndirectCount`（外加一个显存计数器缓冲）：连“到底画多少条”这个最后的 CPU 常量也推迟到 GPU 执行时再定，逻辑一脉相承。

## 二、谁在触发命令组装：每帧自动运行的固定链路

`build_indirect` 计算着色器不是靠事件临时触发的，而是**每帧渲染前自动运行的常驻步骤**。在 `src/render/frame/record_frame.rs` 的 `record_frame` 里，进入主画面渲染之前，两个计算阶段按固定顺序执行：

```rust
if let Some(cull) = &features.frustum_cull {
    cull::record(...);     // 1. 视锥剔除：写可见标记
}
if let Some(indirect) = &features.indirect {
    indirect::record(...); // 2. 命令组装：写间接绘制命令
}
```

每帧在 CPU 准备 `RenderFeatures` 时，只要当前在场物体数大于 0，就会装入 `features.indirect` 并自动录制；如果场景是空的（或所有物体都还在等待资产上传），在场数为 0，`features.indirect` 就是 `None`，整段命令组装和主绘制自动跳过，不会出现在命令缓冲里。它和视锥剔除放在同一条图形命令缓冲里、同一个队列提交，靠录制顺序和内存屏障自然衔接。

这里顺便记下当初做过的一个架构取舍：**为什么不把命令组装直接合并进视锥剔除的着色器里，一次派发干完两件事？**

主要有三个原因：

1. **职责清晰，方便以后扩展**：剔除负责判断“看得见还是看不见”，组装负责把“最终决定要画的物体”拼成硬件命令。后面还要加遮挡剔除（Hi-Z）和细节层次选择（LOD），把“算可见性”和“拼绘制命令”拆开，中间才能轻松插进更多筛选阶段（官方 Bevy 也是分成 `mesh_preprocess` 和 `build_indirect_params` 两步）。
2. **开关控制不对称**：视锥剔除允许在调试面板随时关掉做对比测试；关掉时剔除计算着色器根本不派发（直接把标记填全 1），但命令组装**每一帧都必须运行**才能产出绘制命令。硬塞进一个着色器里，就得额外往着色器里传各种开关分支。
3. **保持管线布局稳定**：拆开之后，5.2 写好的视锥剔除着色器和管线布局几乎不用动，降低了改动面和出错风险。

代价只是多读了一遍标记缓冲、多了一次极轻量的计算派发，换来的是整个 GPU 驱动管线非常清爽的可扩展性。

## 三、内存布局谁说了算：规范强制面 vs 引擎私有约定

同样是存在显存里的结构体，为什么有的改一个字段顺序就会直接画花，有的却可以随便调整？看 `IndirectCommand` 和 `ObjectRecord` 的对比就彻底清楚了。

**`IndirectCommand` 必须严丝合缝照抄 Vulkan 规范**，因为硬件命令解析器会按写死的字节偏移直接去读它：

```c
typedef struct VkDrawIndexedIndirectCommand {
    uint32_t indexCount;
    uint32_t instanceCount;
    uint32_t firstIndex;
    int32_t  vertexOffset;  // 规范里是有符号 32 位整数（允许负偏移）
    uint32_t firstInstance;
} VkDrawIndexedIndirectCommand; // 总计 20 B，数组步长必须为 4 的倍数
```

WGSL 着色器里的 `IndirectCommand`（位于 `shaders/common/instance.wgsl`）就是这份 C 结构体的逐字节镜像：5 个 4 字节字段顺序完全一致，其中 `vertex_offset` 按规范声明为 `i32`（网格池偏移本身恒非负，类型对齐规范即可），Rust 侧以 `INDIRECT_COMMAND_SIZE = 20` 和编译期布局校验门禁保证跨端一致。只要字段错开哪怕 4 个字节，GPU 就会把 `firstIndex` 当成 `instanceCount` 去画，画面立刻崩坏甚至越界。

**`ObjectRecord` 则是完全由引擎自己说了算的私有约定**：对象表是我们自己建的普通 SSBO，里面存什么字段、占 48 B 还是 64 B、包围盒放前面还是放后面，Vulkan 根本不管，它只认这是一个 `STORAGE_BUFFER`。只要我们 Rust 侧的打包函数和 WGSL 侧的结构体定义保持一致（靠静态偏移断言和编译期门禁互证），想怎么调整都可以。

**划分标准非常简单**：

- 凡是 **Vulkan 硬件或驱动要亲手按固定格式解读的数据**（比如间接绘制命令、顶点属性格式、索引类型），布局由 Vulkan 规范死死规定，半个字节都不能偏。
- 凡是**通过描述符传给我们自己着色器读的数据**（比如各种 SSBO 和 UBO），布局是我们 Rust 代码和自己 WGSL 着色器之间的内部契约，只要求两端严格对齐即可。

`IndirectCommand` 之所以特殊，是因为它两头都沾：计算着色器往里写的时候，它是普通 SSBO；图形管线消费它的时候，硬件要按规范格式硬解。因此两端都必须严格贴合规范。后面步骤 6 引入 Hi-Z 深度金字塔时，决定给金字塔建独立小描述符布局而不塞进 set2，用的正是“着色器自用数据归引擎自主设计”这条原则。
