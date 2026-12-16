# Hi-Z 遮挡流程：一帧里深度数据如何变成遮挡判定

步骤 6.1 在视锥剔除之后加入了遮挡测试，并在渲染结束后引入了第四条 GPU 数据链——深度金字塔。本文按一帧内的时间先后顺序，把深度数据怎么生成、怎么跨帧复用、怎么并入绘制命令、以及遇到窗口缩放或相机跳变时怎么兜底完整走读一遍；详细压测验收记录见[施工记录](6.1.1-6.1.6-Hi-Z遮挡施工记录：测试实体载具、深度金字塔、遮挡第二pass与A_B计量.md)。

**核心判断：原始深度附件只活在当前帧，帧尾被计算着色器逐级压缩成 Hi-Z 金字塔后跨帧保存；两帧后的同一帧槽借助既有的帧完成栅栏直接读取这份金字塔做遮挡判断，并把结果合并回视锥可见标记，下游命令组装完全无需修改。**

## 一、涉及哪些文件，各自干什么

6.1 最初把 Hi-Z 和遮挡测试写在 `visibility/hiz.rs` 与 `visibility/occlusion.rs` 里；在后续模块整理中，它们按职责拆进了 `visibility/` 下的资源、阶段和配置子目录。下面列出当前仓库中对应的真实文件与分工：

| 文件 | 职责 |
| --- | --- |
| [shaders/gpu_driven/hiz_downsample.wgsl](../../../../../ash_renderer/shaders/gpu_driven/hiz_downsample.wgsl) | 深度归约着色器：把上一级每 2×2 像素取最小值写入下一级（反向深度方向与奇数尺寸边缘合并都写在此处） |
| [shaders/gpu_driven/occlusion.wgsl](../../../../../ash_renderer/shaders/gpu_driven/occlusion.wgsl) | 遮挡测试着色器：投影 AABB 8 角点 → 选 mip 层 → 4 点取最小值比较，合并写回 `b3`，同时独立写入 `b6` 供诊断 |
| [render/passes/visibility/resources/hiz_pyramid.rs](../../../../../ash_renderer/src/render/passes/visibility/resources/hiz_pyramid.rs) | `HizPyramid` 资源本体：双帧槽 `R32_SFLOAT` 金字塔图像与视图、归约与遮挡描述符、读回统计，以及 reverse-Z 判定纯函数 |
| [render/passes/visibility/passes/hiz_reduce.rs](../../../../../ash_renderer/src/render/passes/visibility/passes/hiz_reduce.rs) | `HizReducePass`：金字塔逐级归约的计算管线与录制逻辑 |
| [render/passes/visibility/passes/occlusion.rs](../../../../../ash_renderer/src/render/passes/visibility/passes/occlusion.rs) | `OcclusionPass`：遮挡测试计算管线与 80 字节推送常量（push constant）打包 |
| [render/passes/visibility/config/occlusion.rs](../../../../../ash_renderer/src/render/passes/visibility/config/occlusion.rs) | 遮挡配置与保护逻辑：`OcclusionSettings`、`OcclusionDiagnostics`、`OcclusionGate` 相机跳变检测，以及 CPU 侧投屏参照函数 `aabb_screen_rect` |
| [scene/mechanism/generation/test_entities.rs](../../../../../ash_renderer/src/scene/mechanism/generation/test_entities.rs) | 测试几何生成：五种基础形状加颜色缓存，用于搭建“前墙挡后物”的遮挡样本 |
| [remote/edit/shapes.rs](../../../../../ash_renderer/src/remote/edit/shapes.rs) | BRP（远程调试协议）的 `spawn_shape` 入口薄壳 |

此外，为了把整条链贯通，周边既有模块也做了配套改动：

- **深度目标与录制**：[depth.rs](../../../../../ash_renderer/src/render/core/target/depth.rs) 为深度附件补充了采样用途；[record_frame.rs](../../../../../ash_renderer/src/render/frame/record_frame.rs) 将主渲染深度 `storeOp` 改为 `STORE`，并在主渲染后插入深度布局屏障与金字塔归约录制。
- **实例表与计时**：[instance_table.rs](../../../../../ash_renderer/src/render/resident/tables/instance_table.rs) 新增第 6 号绑定（`b6`）存放独立遮挡标记环；[gpu_timer.rs](../../../../../ash_renderer/src/render/stats/gpu_timer.rs) 扩展了 GPU 时间戳位（6.1 时从 4 位扩至 5 位，后续扩展至 8 位），把建塔耗时单独记为 `gpu_hiz_ms`。
- **帧调度与销毁顺序**：[visibility.rs](../../../../../ash_renderer/src/driver/render_loop/prepare/visibility.rs) 与 [visibility_gpu.rs](../../../../../ash_renderer/src/render/passes/visibility/visibility_gpu.rs) 负责帧首门控与调度；窗口缩放时同步重建金字塔；程序退出时的销毁顺序严格保证先拆管线和金字塔视图，再拆深度图像与帧池。
- **调试与面板**：[remote/features/cull.rs](../../../../../ash_renderer/src/remote/features/cull.rs) 提供开关、探针与金字塔读回接口；[overlay/tool_window/culling.rs](../../../../../ash_renderer/src/overlay/tool_window/culling.rs) 与 [ui.rs](../../../../../ash_renderer/src/overlay/framework/ui.rs) 展示面板开关与状态。

## 二、一帧之内：数据按时间顺序怎么流转

记当前正在录制的帧槽为 `s`（双帧槽轮转，0 和 1 交替）。由于两帧前也是同一个槽 `s` 在工作，此时它里面的金字塔内容正好来自两帧前的渲染结果：

1. **帧首准备（等待旧帧完成后）**：CPU 确认帧槽 `s` 的 fence（栅栏，表示两帧前提交的 GPU 任务已经全部完成）已经通过，组装本帧在场对象列表并更新缓冲区。同时 `OcclusionGate` 拿本帧相机位姿与两帧前对比，判断本帧是正常跑遮挡测试，还是触发跳过保护。
2. **视锥剔除计算**：运行 `cull.wgsl`，把每个物体在不在视野里的结果写入可见标记环 `b3`（1 表示可见，0 表示在视野外）。
3. **遮挡测试计算**：运行 `occlusion.wgsl`，读取对象包围盒、视锥标记 `b3` 以及**本帧槽 `s` 的 Hi-Z 金字塔**。着色器算出每个物体的保守遮挡结论，把纯遮挡结果写入独立环 `b6`，把“视锥可见且未被遮挡”的合并结果写回 `b3`，最后插入屏障交给下游。如果遮挡关闭、空场景或触发了保护回退，这一步整段跳过——`b3` 保持纯粹的视锥结果，`b6` 统一填成全可见（1）。
4. **间接绘制命令组装与绘制**：运行 `build_indirect.wgsl`，照常读取 `b3` 生成绘制命令并提交一次间接绘制。由于 `b3` 的格式和语义没变，这一步一行代码都不用改。
5. **主画面渲染写入深度**：正常渲染不透明物体并写入深度缓冲区，关键点是结束时设置 `storeOp = STORE`，把深度值留在显存里供接下来采样。
6. **深度图布局转换屏障**：渲染结束后，把深度附件的布局从 `DEPTH_ATTACHMENT_OPTIMAL` 转成只读采样的 `DEPTH_READ_ONLY_OPTIMAL`，等待片元测试完成后再让计算着色器读取。
7. **逐级归约生成新金字塔**：`HizReducePass::record` 先把本帧槽 `s` 的金字塔图像切到 `GENERAL` 布局（首帧从 `UNDEFINED` 切入，后续帧则加屏障确保前面步骤 3 已经读完旧金字塔），再逐级派发 `hiz_downsample.wgsl` 做 2×2 取最小值，每两级之间插入计算写到读的内存屏障。
   - **关于层级起点的说明**：6.1 初版按全分辨率分配金字塔但跳过 `level 0`，从 `level 1` 开始写；**步骤 13.3 之后已优化为直接从半分辨率 `mip 0` 起建**（省 75% 显存），`level 0` 直接采样全分辨率深度附件，`level >= 1` 采样上一级金字塔。
8. **记录 GPU 耗时**：在归约前后打时间戳，把金字塔生成时间记入 `gpu_hiz_ms`。
9. **进入下一帧**：下一帧画主画面时，原始深度附件照常以 `UNDEFINED` 进场清空重画；真正跨帧留存下来当证据的，是刚刚写好的这一份金字塔。

## 三、各级缓冲与生命周期一览

```text
深度附件（D32 × 2 帧槽）         ── 每帧清 0 重画，帧尾只读采样，下帧照常丢弃
  └─ 归约计算链（逐级 2×2 取 MIN）── 写入 R32_SFLOAT 金字塔（× 2 帧槽）
                                       │ 保持 GENERAL 布局，支持回读统计
                                       ▼
遮挡测试计算（读取当前槽 s 的金字塔）── 帧槽 fence 保证读到两帧前写完的数据
        ├─ 写入 b6（独立遮挡标记，× 2 帧槽）── 专门用于 A/B 对比和统计
        └─ 写回 b3（视锥 ∧ 未被遮挡）       ── 下游命令组装直接消费，无需改动
```

这里有两组不同的生命周期和两个状态计数器需要分清：

- **图像对象寿命 vs 内容寿命**：金字塔显存图像跟着窗口交换链（swapchain）走，只在窗口尺寸变化时一起销毁重建；而图像里的数据每帧帧尾都会被计算着色器整张覆盖，不经过资产上传链路。
- **预热计数（`warmup`）**：`HizPyramid` 在刚创建或窗口重建后，把 `warmup` 设为 2，每实际提交一次归约减 1。只要 `warmup > 0`，遮挡测试就自动跳过，等两帧槽都填进有效深度后再放开。
- **诊断记录（`OcclusionDiagnostics`）**：只记录开关状态、本帧有没有派发、跳过原因（关闭 / 视锥关 / 预热中 / 相机跳变）以及纯遮挡判可见的行数，只给面板和工具看，不反向影响渲染决策。

## 四、异常与边界情况怎么处理

- **窗口大小变化（resize）**：帧首检测到窗口变化时，先等 GPU 空闲（`device_wait_idle`），再按顺序重建交换链、深度附件和金字塔，同时重置描述符池（避免重复分配触发 `OUT_OF_POOL_MEMORY`）并把预热计数重新设为 2。之后自动跳过两帧遮挡测试，第三帧起恢复正常。
- **相机瞬间跳变**：`OcclusionGate` 追踪两帧窗口内的累计位移和旋转，超过 0.5 世界单位或 15° 就直接跳过本帧遮挡测试；稳定两帧后自动恢复。因为跳过窗口只有短短 2 帧，外部轮询工具很难刚好撞上，正确性主要靠单元测试验证。
- **空场景**：场上物体数 `bound == 0` 时，视锥和遮挡测试都不派发，但金字塔归约仍正常执行。由于深度图全为清屏值 0，归约出的金字塔也全为 0，所有物体天然判为可见，安全无副作用。
- **窗口最小化**：整帧直接跳过 Vulkan 录制，既不做遮挡也不做归约，预热计数器也不会错误递减，保证计数器与真实执行次数严格一致。
- **程序退出清理**：销毁顺序固定为先释放管线与金字塔视图，再释放底层深度图像和帧池，防止悬空视图句柄引发校验错误。

## 五、常用调试与验收命令

通过 `tools/brp.py` 可以实时检查遮挡链的每一步：

| 命令 | 能看到什么 |
| --- | --- |
| `brp.py cull-stats` | 对比 GPU 标记与 CPU 视锥参照，列出被遮挡剔除的具体实体清单，以及遮挡开关、是否派发、跳过原因等状态 |
| `brp.py occlusion-set --enabled false\|true` | 运行时开关遮挡剔除，做 A/B 对比（关闭时跳过派发，并把 `b6` 填成全可见） |
| `brp.py occlusion-probe [--entity E]` | 用 CPU 参照函数重算指定物体的投影矩形、mip 层、4 点采样值、最弱遮挡深度和物体最近深度，逐项核对着色器结果 |
| `brp.py hiz-census [--level N]` | 把金字塔数据读回 CPU，统计每一级的最小值、最大值、均值和背景 0 占比 |
| `brp.py perf-stats` | 查看包含 `gpu_hiz_ms` 在内的各阶段耗时分位数 |
| `brp.py spawn-shape <shape> --color R G B ...` | 快速生成墙体和目标物体用于搭建遮挡测试场景 |

## 六、6.1 阶段的工程改动概要

6.1 初版落地共涉及 26 个文件、约 +2752 / −64 行代码，按四步提交完成：先搭好测试形状生成，再落地深度金字塔、遮挡计算管线、帧循环编排与调试工具，最后补齐 `OcclusionGate` 单元测试。

整个实现中有三个核心取舍值得记住：第一，Hi-Z 金字塔走独立的小描述符布局，不硬塞进实例表的全局描述符集，这样窗口缩放重建金字塔时不会牵连其他管线；第二，独立留出 `b6` 做归因统计、同时把合并结果写回 `b3`，让命令组装零改动；第三，在既有的 GPU 计时器上顺延增加时间戳，而不是另起一套计时系统。
