# Context、Swapchain、FramePool 三者关系：资源平级，对象分层

打开宿主壳代码时，很多人第一个冒出来的疑问就是：在 Bevy 的 `World` 里，`Context`、`Swapchain` 和 `FramePool` 都被直接注册成了 `Resource`，它们之间到底是平级关系，还是有上下层依赖？这篇文章把它们从存储、依赖和生命周期三个角度拆开看清楚。

**它们只在 Bevy 的存储层是平级的；从 Vulkan 对象依赖来看，`Context` 是共同的底层基础，`Swapchain` 和 `FramePool` 各自依赖它且彼此独立；从生命周期来看，三者分属进程级、窗口尺寸级和帧级，创建自上而下，销毁必须严格反序。**

## 三个类型各自负责什么

先用一张表把步骤 2 清屏原型里这三个类型的职责和边界摆在一起看：

| 类型 | 一句话定位 | 持有内容（步骤 2 原型） | 生命周期与重建 | 销毁顺序 |
|---|---|---|---|---|
| `vulkan::Context` | 整个渲染器的设备与队列基础 | `Entry`、`Instance`、`surface_fns`、`Surface`、验证层回调、`PhysicalDevice`、`Device`、`queue_family_index`、`Queue` | 进程级，不重建 | 先 `device_wait_idle`，再依次销毁 `Surface` → 验证层回调 → `Device` → `Instance` |
| `swapchain::Swapchain` | 窗口上轮流显示的一组画布及规格 | `swapchain_fns`、克隆的 `Device` 句柄、`SwapchainKHR`、图像列表、图像视图、像素格式、尺寸 | 窗口尺寸级，改尺寸时调 `rebuild()` 整体重建 | 图像视图 → 交换链（可重复调用） |
| `frames::FramePool` | 限制并发帧数并管理每帧录制与同步资源 | 克隆的 `Device` 句柄、命令池、2 组帧槽资源（命令缓冲、信号量、`in_flight` 栅栏）、当前槽位游标 `current` | 帧级，不随窗口改尺寸重建，按槽位轮流复用 | 先销毁同步对象，再销毁命令池 |

逐个说明它们在渲染器里的角色，以及在 Unity / D3D 里的对应物：

- **`Context`（设备与队列基础）**：回答“在这台机器上，Vulkan 环境长什么样”——包括驱动加载器、实例、窗口表面、选中的物理显卡、逻辑设备和提交队列。全项目几乎所有 Vulkan 创建和提交操作都要经过它，相当于 Unity 的 `GfxDevice` 或 D3D 里的 `ID3D11Device + IDXGIFactory` 组合。单窗口宿主壳阶段暂时把窗口级的 `Surface` 也放在里面；未来如果支持多窗口，可以把 `Surface` 单独拆出来。
- **`Swapchain`（轮换画布管理）**：管理显示系统手里那一排后台画布的使用权与规格，包括像素格式（如 `BGRA8_UNORM`）、当前分辨率（来自窗口表面的 `current_extent`）和画布数量（`min_image_count + 1`，在 `MAILBOX` 模式下至少 3 张）。窗口大小一变，整条交换链就要先销毁旧的、再创建新的。这对应 D3D 的 `IDXGISwapChain`，`rebuild()` 对应的就是 `ResizeBuffers`（只是 D3D 隐式帮你做了，Vulkan 要手动拆旧建新）。
- **`FramePool`（每帧工作区与并发控制）**：规定 CPU 最多只能领先 GPU 两帧（`MAX_FRAMES_IN_FLIGHT = 2`），第 `N` 帧准备重用资源前，必须等第 `N - 2` 帧在 GPU 上跑完。为此它准备了 2 组彼此隔离的工作区（命令缓冲和同步对象），每帧轮换使用，相当于 D3D12 里按帧轮转的 command allocator 和 frame fence。

> **现行工程修正提醒**：上面表格展示的是步骤 2 清屏原型的早期布局。后来在步骤 3.2 和后续开发中有两项重要演进，阅读代码时务必注意：
>
> 1. **`render_finished` 信号量已从 `FramePool` 移入 `Swapchain`**，改为按交换链每张画布单独分配（因为帧栅栏无法证明显示系统已经消费完上屏信号量，按画布分配才符合 Vulkan 规范）。
> 2. **`FramePool` 后来新增了每帧槽一份的屏幕深度附件**，窗口改尺寸时会重建深度图尺寸，但命令池、命令缓冲和同步对象依然原封不动复用。详细现状见《[代码阅读路线：地基](../../../docs/阅读路线/地基.md)》与《[交换链与呈现](../../../docs/笔记/同步与队列/交换链与呈现.md)》。

## 从三个视角看清它们怎么协作

![Context、Swapchain 与 FramePool 的依赖与生命周期关系](./_assets/one-root-two-branches-2.png)

*图注：上方蓝色框是进程级的 `Context`（设备与队列）；左下绿色框是窗口尺寸级的 `Swapchain`（图中标为“画布租约”，指交换链管理的后台画布组）；右下橙色框是帧级的 `FramePool`（图中标为“节拍器+每帧工具包”，指限制并发帧数并管理每帧命令缓冲与同步对象的资源池）。下方两个模块之间用虚线隔开，表示它们彼此不持有对方的引用；左右长箭头分别表示创建顺序和退出时的销毁顺序。*

### 视角一：启动时的创建依赖

启动初始化时，先完整建出 `Context`，再分别拿 `&ctx` 去创建 `Swapchain` 和 `FramePool`：

```text
Entry → Instance → Debug Messenger
      → Surface（Win32 窗口句柄）
      → PhysicalDevice → Device → Queue
      └──────── 全部收进 vulkan::Context ────────┘

Context::new(wrapper)
   ├─→ Swapchain::new(&ctx)   窗口尺寸级模块
   └─→ FramePool::new(&ctx)   帧级模块

Swapchain 与 FramePool 彼此零字段引用：
它们各自只克隆一份 Device 句柄供自己 Drop 时销毁资源；
运行期间的全部配合，都通过 draw_frame 的函数参数传递。
```

### 视角二：一帧内的运行分工

每一帧运行 `draw_frame` 时，三个对象轮流上场完成一帧渲染（具体每一步的同步细节见《[帧流程：一帧之内各 Vulkan 对象如何接力](帧流程：一帧之内各Vulkan对象如何接力.md)》）：

```text
draw_frame 每帧执行顺序：
  1. 等待当前帧槽空闲    FramePool 负责 —— 等 in_flight 栅栏确认上一轮 GPU 执行完毕
  2. 按需重建交换链      Swapchain 负责 —— 窗口改尺寸时，借 Context 重查能力、先拆旧后建新
  3. 申请可写画布        Swapchain 负责 —— 返回画布与编号，并登记 FramePool 传入的 image_available
  4. 录制命令并提交      FramePool 负责 —— 录制渲染命令（现行代码在提交前一刻重置栅栏），经 Context 的队列提交
  5. 提交上屏            Swapchain 负责 —— 把画好的画布交还呈现引擎（等 render_finished）
  6. 推进帧槽游标        FramePool 负责 —— current = (current + 1) % 2
```

（注：步骤 2 原型把重置栅栏和等待写在了第 1 步 `wait_and_reset` 里；现行代码为了防止中途 `OUT_OF_DATE` 跳过提交导致下帧死等，已把重置栅栏延后到第 4 步真正提交之前。）

### 视角三：整个运行期间的存活时间

```text
Context    ████████████████████████████████████  跟进程一起存活，不重建
Swapchain  ███████▒▒▒▒▒▒▒▒▒▒███████████████████  ▒ = 窗口改尺寸时销毁旧链、创建新链
FramePool  ████████████████████████████████████  同步对象与命令池不重建，按槽位轮换
           ↑ 创建顺序自上而下；退出拆除顺序严格自下而上（帧级 → 窗口尺寸级 → 进程级）
```

## 为什么说“平不平行”取决于看哪一层

| 观察视角 | 是否平行 | 真实关系 |
|---|---|---|
| **Bevy ECS 存储层** | 平行 | 三个彼此独立的 `Resource`；虽然插入时按创建顺序插入，但 `World` 清场时销毁 `Resource` 的顺序不固定，所以退出系统里必须手动按反序 `remove_resource` |
| **Vulkan 对象依赖层** | 不平行（1 个基础 + 2 个独立模块） | `Swapchain` 和 `FramePool` 都离不开 `Context`，但两者彼此没有字段引用——重建交换链时，`FramePool` 里的命令池和同步槽位完全不受影响 |
| **生命周期时间轴** | 不平行（三层嵌套） | 进程级 > 窗口尺寸级 > 帧级；创建必须由外到内，销毁必须由内到外，顺序反了就会触发 `IN_USE` 或销毁后访问错误 |

还有一个读代码时容易看偏的小细节：`Swapchain` 和 `FramePool` 结构体里各自保存了一份 `ctx.device.clone()`。在 `ash` 库里，`Device` 本质上是一份可低成本克隆的句柄加函数指针表。保存它并不是把 `Context` 嵌套了进来，只是为了让各自在 `Drop` 时有能力调用 `vkDestroy*` 销毁自己名下的 Vulkan 对象。依赖方向依然严格保持单向：上层模块依赖 `Context`，绝不反向依赖。

## 最容易混淆的一点：帧槽位和画布序号是两个独立循环

在 `draw_frame` 里同时存在两个循环编号，它们各自转各自的，**绝对不要用其中一个去推算另一个**：

![帧槽位与交换链画布序号是两个各自轮转的独立循环](./_assets/two-independent-loops.png)

*图注：左环是 CPU 侧的帧槽位轮转（2 组资源交替使用，每提交一帧切换一格）；右环是显示引擎侧的画布序号轮转（3 张画布，由呈现引擎按出图节奏返回编号）。两环中间的虚线表示它们没有固定对应关系，绝不能互相推导。*

| 循环编号 | 对应对象 | 循环周期 | 由谁驱动前进 |
|---|---|---|---|
| 帧槽游标 `frames.current` | `FramePool` 里的 2 组帧资源 | 模 2 循环（0、1 交替） | CPU 每提交一帧调用 `advance` |
| 画布序号 `image index` | `Swapchain` 里的 3 张后台画布 | 模 3 循环（0、1、2） | 显示引擎根据屏幕刷新与出图节奏返回 |

既然 `Swapchain` 和 `FramePool` 互不持有引用，它们每一帧怎么配合？答案是 **通过函数参数传句柄**。例如 `Swapchain::acquire(&self, semaphore: vk::Semaphore)` 只需要你临时把 `FramePool` 里的 `image_available` 传进去，并不要求 `Swapchain` 存下对 `FramePool` 的引用。

这样设计把 **所有权** 和 **运行时协作** 分得很干净：所有权解耦保证了交换链重建时不会牵连帧槽池，函数参数传递则让每帧的同步握手依然顺畅。（在现行工程里，`render_finished` 直接归 `Swapchain` 按画布序号管理，通过 `acquire` 返回的 `PresentTarget` 一起交给录制阶段，语义更彻底。）

## 和 Unity / D3D 的结构对照

| 结构问题 | 本项目 | D3D / Unity 对应 |
|---|---|---|
| 所有资源从哪里出发 | `Context`（进程级） | `ID3D11Device` + `IDXGIFactory` ≈ Unity `GfxDevice` |
| 后台画布和帧同步有没有绑定关系 | `Swapchain` 挂在窗口表面上，与帧槽池解耦 | `IDXGISwapChain` 挂在设备上，与每帧的 fence 互不隶属 |
| 帧资源和画布分别怎么编号 | 帧槽位（模 2）和画布序号（模 3）分开 | D3D12 官方拆成 `FrameIndex` 和 `BackBufferIndex` 两个索引 |
| 窗口尺寸过期谁来发现和处理 | `Swapchain` 返回 `SwapchainOutOfDate`，外层调度重建 | D3D 通过 `ResizeBuffers` 内部处理，不暴露同款错误码 |

其实 D3D 和 Unity 底层也是同样的一套分层结构，只是引擎把它们包装在了幕后；自己用 Vulkan 写一遍，刚好可以把这三层关系看得清清楚楚。

## 历史背景与现行工程对照

回顾这套结构，最省心的记忆方式就是 **看名字知寿命**：看到 `Context` 就知道它跟进程同寿，看到 `Swapchain` 就知道窗口改尺寸时要重建它，看到 `FramePool` 就知道它按帧槽轮流复用。

本文按步骤 2 宿主壳时期的模块结构（`vulkan.rs`、`swapchain.rs`、`frames.rs`、`host.rs`）讲解三者关系；拆分动机见《[Context 与 Swapchain 分家：按生命周期拆分](Context与Swapchain分家：按生命周期拆分.md)》。现行工程已把源码重构到 `src/render/core/device/`、`src/render/frame/` 与 `src/driver/`，并补齐了 `render_finished` 按画布分配与提交前重置栅栏两项关键修正，最新代码全貌请见《[代码阅读路线：地基](../../../docs/阅读路线/地基.md)》与《[交换链与呈现](../../../docs/笔记/同步与队列/交换链与呈现.md)》。
