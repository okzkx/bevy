# egui 裸接 ash 讲解：输入桥、每帧 pass 与 GPU 后端（含 frenderer Dear ImGui 对照）

在禁用 Bevy 官方渲染器（`bevy_render`）的宿主里，现成的 `bevy_egui` 挂不上，所以我们在步骤 3.7 亲手把 `egui` 接到了自研的 `ash` Vulkan 渲染器上。这篇文档把这套接线从头到尾讲明白，依次回答五个核心问题：`egui` 怎么拿到鼠标输入？拿到输入后做了什么？怎么把界面画到 Vulkan 画布上？每帧是不是把界面和字体贴图全部重新生成一遍？以及这套写法和旧项目 `frenderer` 的 Dear ImGui 接线到底差在哪里（其中第 5.2 节记录了一项新排查出的重要发现：`frenderer` 的 UI 顶点通道存在每帧重建缓冲且释放时让整张显卡停机等待的问题）。

**把 `egui` 裸接到自研 Vulkan 渲染器，本质上是自己补齐官方生态拆出来的三块积木——输入桥、`Context` 驱动与 GPU 渲染后端；立即模式每帧重建的只是界面声明，窗口状态和字体图集都常驻缓存，而本项目与 `frenderer` 最大的实质差异，只落在“显存缓冲复用与同步纪律”以及“贴图靠 bindless 编号还是靠重绑描述符集”这两处。**

## 1. 整体框架：自己补齐三块积木

在 `egui` 官方生态里，把一个界面显示到屏幕上被拆成三块职责：

1. **输入桥（官方由 `egui-winit` 负责）**：把操作系统窗口事件翻译成 `egui` 认识的 `RawInput`。
2. **`egui` 核心驱动**：调用 `Context` 跑完一轮界面布局与交互计算，吐出绘制形状和字体图集变化。
3. **GPU 渲染后端（官方由 `egui-wgpu` 负责）**：把形状三角化（镶嵌）成顶点，更新字体贴图并提交给显卡画出来。

`bevy_egui` 原本把这三块全包了，但它必须挂在 `bevy_render` 上，我们的宿主禁用了 `bevy_render`，因此步骤 3.7 由我们自己补齐了全部三块（括号内注明现行整理后的路径）：

| 官方对应模块 | 本项目实现位置 |
|---|---|
| `egui-winit` | 输入桥：`overlay/framework/egui_input.rs`（步骤 3.7 时期叫 `input.rs`） |
| `egui` 核心驱动 | `overlay/framework/ui.rs`（管理状态、字体、每帧 pass 与调试窗口） |
| `egui-wgpu` | `overlay/framework/paint.rs`（图集镜像、顶点环、组装 `UiPaint`）+ `render/passes/overlay/passes/overlay_pipeline.rs`（UI 管线）+ `render/frame/record_frame.rs` 的 UI 绘制段 |

跨系统的单帧数据流非常干净：**`Update` 阶段的 `run_egui_pass`（纯 CPU、完全不碰 Vulkan）产出 `EguiFrame`（未三角化的原始形状、缩放系数 `ppp` 和屏幕尺寸）→ `Last` 阶段的 `draw_frame` 里调用 `paint_overlay` 把它转成 `UiPaint` → `record_frame` 接着在 3D 场景之后把 UI 叠画上去。** CPU 侧和 GPU 侧只在 `EguiFrame` 这一个资源上交接。

## 2. 输入桥：`egui` 怎么拿到鼠标和键盘信息

`egui` 核心库完全不碰操作系统窗口，它只认 `RawInput.events` 这一条事件列表。在 Bevy 里，窗口消息先由 `bevy_winit` 从 Win32 转成 ECS 消息队列，我们的输入桥在 `Update` 里用 `MessageReader` 分类取出再翻译：

- **鼠标移动**：`CursorMoved` 转成 `egui::Event::PointerMoved(pos)`。Bevy 给出的就是窗口逻辑像素，正好等于 `egui` 使用的逻辑点（points）单位，无需换算；同时把最新坐标记进跨帧资源 `EguiInput.pointer_pos`。
- **鼠标按键**：Bevy 的 `MouseButtonInput` 事件**本身不带坐标**，这是 Bevy 输入层的一个客观坑。输入桥必须从 `EguiInput.pointer_pos` 补上当前坐标，再拼成 `PointerButton { pos, button, pressed, modifiers }`；如果鼠标已经移出窗口（`CursorLeft` 会把 `pointer_pos` 清空为 `None`），按键事件就直接丢弃。
- **滚轮**：`MouseWheel` 如果是按行滚动（`Line`）直接透传；如果是按像素滚动（`Pixel`）则除以 `ppp`（每逻辑点对应的物理像素数，即屏幕缩放系数）换算成 points，和 `egui-winit` 保持一致。

这里有两个容易踩坑的设计细节：

1. **跨类事件只能按固定顺序近似还原**：Bevy 把键盘、鼠标移动、鼠标按键、滚轮分别存进不同的消息缓冲里，拿不到跨类型的全局到达顺序；而 `egui-winit` 直接消费按到达顺序排好的单条事件流。我们的输入桥刻意排成“键盘 → 指针移动/离开 → 鼠标按键 → 滚轮”的顺序，**把指针移动排在按键前面**，这样同一帧内同时发生“移动 + 点击”时，按键事件才能带上本帧的最新位置（否则会拿到上一帧的旧坐标，第一帧甚至因为是 `None` 被整条丢掉）。
2. **修饰键走快照加变化补发**：`egui 0.36` 的 `RawInput` 没有顶层 `modifiers` 字段，修饰键状态只附带在每条具体事件里。输入桥会实时查询 `ButtonInput<KeyCode>` 生成当前快照附给每个事件，并且一旦发现快照和上一帧不同，就补发一条 `ModifiersChanged`。

屏幕尺寸方面，`RawInput.screen_rect` 填的是窗口逻辑尺寸（左上角为原点，单位 points）；缩放系数 `ppp` 则在每帧开始前通过 `ctx.set_pixels_per_point(scale_factor)` 单独告诉 `Context`。

## 3. 拿到输入之后：`egui` 的每帧 pass 在做什么

`Update` 里的 `run_egui_pass` 按固定三步驱动 `egui`：

```text
ctx.set_pixels_per_point(ppp)
ctx.begin_pass(raw)            ← 喂入本帧 RawInput
    debug_window(&ctx, ...)    ← 立即模式界面代码，每帧重跑
ctx.end_pass()                 ← 拿到 FullOutput
```

在 `begin_pass` 内部，`egui` 会把零散的原始事件加工成高层交互语义：鼠标最新位置、按住状态、点击与拖拽的判定（按下到抬起位移小于阈值算点击）、悬停命中测试（检查指针坐标落在哪个控件矩形里）。

接着运行我们的 `debug_window`。像 `ui.selectable_value(mode, RenderMode::Unlit, "unlit")` 这样的立即模式调用，会当场判断是否被点击；一旦点击成立，立刻修改 ECS 里的 `RenderMode` 资源。**整条交互闭环完全不经过 Vulkan**：UI 改掉 ECS 资源 → 同一帧 `Last` 阶段的 `draw_frame` 读到新的 `RenderMode` 并写进每帧 UBO → 提交给显卡后，头盔立刻就切了着色模式。

`end_pass()` 返回的 `FullOutput` 里有两块数据需要处理：

- **`shapes`（未三角化的原始形状）**：保存为 `ClippedShape`（左上角原点、points 域），留到 `draw_frame` 才做三角化。刻意不在 `Update` 里提前写顶点环，是因为写 GPU 顶点缓冲之前必须先等帧首的 `wait_for_slot` 栅栏确认上一轮绘制已经用完这块缓冲。
- **`textures_delta`（字体图集变化增量）**：必须在 `Update` 出口**立刻**合并进 CPU 侧的 `AtlasMirror` 并清空。原因有两个：第一，`egui` 的 `TexturesDelta` 析构时会检查自己有没有被消费，没消费会打告警；第二，窗口最小化时 `Update` 照常运行但 `draw_frame` 会整帧跳过，如果把增量拖到 `draw_frame` 再处理，就会被下一帧覆盖丢掉。

中文字体方面，在 `egui` 默认拉丁字体之后，追加加载了 Windows 系统字体 `C:\Windows\Fonts\msyh.ttc`（0 号字面）作为 Proportional 回退字体；读不到时仅打一条警告继续运行，不会因为缺字体而卡死渲染循环。

## 4. 两个常见疑问：pass 和字体贴图是每帧重造吗

### 4.1 `Context` 常驻带记忆，每帧重跑的只是界面声明

`EguiState { ctx }` 在 `Startup` 阶段只创建一次，作为全局资源活满整个进程。每帧重跑的只是 `begin_pass → 构建界面 → end_pass` 这轮求值过程。

所谓立即模式（Immediate Mode）的“每帧重建”，**重建的是界面声明和本帧的形状列表，不是界面状态**。所有跨帧需要记住的信息，全都按控件 ID 保存在常驻的 `Context` 里：

- 调试窗口拖动后的位置、折叠还是展开——我们的业务代码里一个字段都没存，全由 `Context` 记住；
- 每个控件上一帧量出来的尺寸——`egui` 会拿上一帧的尺寸来排这一帧的布局，尺寸变化通常在一帧内收敛（这也是 `egui` 命中测试存在“一帧布局滞后”的原因）；
- 交互状态机（按下的起点、判定点击还是拖拽的计时与位移）；
- 界面动画状态（淡入淡出等）。

所以界面看起来连续稳定，并不是靠“每帧重画凭空变出来的”，而是“每帧重跑的声明 + 常驻在 `Context` 里的记忆”叠加的结果，和 Dear ImGui 的工作原理完全一致。哪怕窗口最小化、`draw_frame` 暂停渲染，`Update` 依然照跑，`Context` 里的全部记忆完好无损。

### 4.2 字体贴图是按需增长的缓存，稳态下每帧零上传

字体图集本体保存在 `egui` 内部的 `epaint::TextureAtlas` 里，**只在出现还没栅格化过的新字符，或者图集塞满需要扩容重排时才会发生变化**。变化会通过 `textures_delta` 通知我们，形式要么是整张新图（`pos: None`），要么是一小块脏矩形补丁（`pos: Some([x, y])`）。

我们的链路分两步消化这些变化：

- **CPU 侧（`AtlasMirror::fold`）**：整图直接替换，脏矩形则按坐标贴进 CPU 镜像数组里，只要有改动就把版本号 `generation` 加 1。
- **GPU 侧（`paint_overlay`）**：只比对 CPU 镜像和 GPU 已传版本的编号差。一旦落后，就把整张镜像作为一张全新的 `GpuImage` 上传进显存，向 bindless 表申请一个新槽位发布，并把旧版本放进延后回收队列（等执行中的帧画完再释放）。步骤 3.7.2 特意采用“整图重传换新槽”，因为当时的上传器只做整图拷贝，代码最简单且和 bindless 天然合拍。

**一旦常用字符全都进过缓存，稳态下每帧都是零上传。** 实测里调试窗口开场 0.85 秒内因为帧率数字、票据号不断冒出新字符，触发了 13 次图集更新加 1 次迟发更新，之后进入稳态彻底零上传。因此稳态下每帧真正的 UI 开销只有三件事：跑一遍 UI 闭包、做一次三角化（`tessellate`），以及把顶点写进顶点环再按裁剪区逐个绘制。

## 5. 与 `frenderer` 的 Dear ImGui 接线全面对照

旧项目 `frenderer` 和本项目其实做的是同一道题：把一个立即模式 GUI 库亲手接到自研 Vulkan 渲染器上（`frenderer` 也没用官方 `ImGui_ImplVulkan`，而是自己写了 257 行的 `gui_renderer_render.rs`）。把两边摊开对照，能把设计差异看得清清楚楚。

### 5.1 总览对照表

| 对比维度 | `frenderer` × Dear ImGui | `ash_renderer` × `egui` |
|---|---|---|
| 输入桥 | 现成库：内嵌的 `imgui-winit-support` | 自写：`overlay/framework/egui_input.rs` |
| 输入事件来源 | 直接拿 winit 单条有序事件流 | Bevy 拆成多个独立消息队列，桥里按类近似排序 |
| 每帧驱动 | `new_frame()` → UI 代码 → `render()` | `begin_pass()` → UI 代码 → `end_pass()` |
| 三角化位置 | 核心库内部做完，`render()` 直接给顶点 | `end_pass()` 给原始形状，GPU 后端自己调 `tessellate` |
| 顶点上传方式 | 每帧新建暂存缓冲 + 设备缓冲各两份，且释放时全设备停机等完 | 固定大小的 `HOST_VISIBLE` 帧槽环，零分配直接写入 |
| 坐标变换 | CPU 算 64 字节正交投影矩阵走推送常量（矩阵内翻 Y） | 16 字节推送常量（逻辑尺寸 + 两个槽号）+ 着色器公式 + `naga` 翻 Y |
| 纹理选择 | 按 `TextureId` 查表，每次绘制重新绑定描述符集 | 槽位编号 `u32` 放进推送常量，整帧零重绑 |
| 字体图集 | 启动时一次性全量预烘焙（包含完整 CJK 字符集） | 按需动态栅格化，脏矩形合成镜像后整图上传新槽 |
| 混合公式（Blend） | `SRC_ALPHA / ONE_MINUS_SRC_ALPHA`（非预乘颜色） | `ONE / ONE_MINUS_SRC_ALPHA`（预乘颜色） |
| 渲染管线形态 | 传统 RenderPass + Framebuffer | Dynamic Rendering，直接在主渲染流程之后接画 |

### 5.2 输入桥的差别不在 GUI 库，而在谁拥有窗口

`frenderer` 自己掌握着 `winit` 事件循环，拿到的是天然有序的单条事件流，所以直接套上社区现成的 `imgui-winit-support` 就行，根本不用操心“鼠标移动和按键谁先谁后”。

本项目多出来的排序、`pointer_pos` 补坐标、修饰键快照，全部源于“窗口由 Bevy 托管，Bevy 把单条事件流拆进了多个 ECS 消息缓冲”。这不是 `egui` 比 Dear ImGui 难接，而是宿主架构决定的。

### 5.3 顶点上传：相同的 20 字节布局，截然不同的同步方式

两边的 UI 顶点格式逐字节一模一样：位置、UV、颜色分别在偏移 0、8、16 字节，步长 20 字节（`epaint` 直接沿用了 Dear ImGui 确立的行业标准格式）。

但把顶点送上 GPU 的方式，两边拉开了天壤之别（这也是本次梳理新排查出的关键发现）：

- **`frenderer`**：`bind_meshes`（`gui_renderer_render.rs:141`）每帧为顶点和索引各调用一次 `ROBuffer::from_data`——每次都要新建一个 `HOST_VISIBLE` 暂存缓冲和一个 `DEVICE_LOCAL` 缓冲，再录一条临时命令缓冲、建一个栅栏、让 CPU 干等它拷贝完。更致命的是替换旧缓冲时触发析构，`RenderBuffer::drop`（`render_vulkan/src/buffer/render_buffer/mod.rs:46`）直接调用了 **`device_wait_idle()`**，每销毁一个缓冲就强迫整张显卡停下来彻底排空。算下来每画一帧 UI，至少触发 4 次全设备停机等待、4 次显存分配和 2 次同步提交，把 CPU 和 GPU 彻底锁成串行，连带拖慢整个 3D 场景渲染。
- **`ash_renderer`**：启动时按同时执行帧数（`MAX_FRAMES_IN_FLIGHT`）建好固定容量的 `HOST_VISIBLE` 顶点/索引环。每帧直接从偏移 0 覆写对应帧槽，零内存分配、零额外提交；只要帧首的 `wait_for_slot` 栅栏等完了上一轮同槽渲染，覆写就绝对安全，和每帧 UBO 遵守完全相同的同步纪律。

客观地说，`frenderer` 那样写功能上完全正确，小规模调试界面也跑得动，是“优先最快跑通”的合理折中；它折射出的不是低级失误，而是在没有建立起显式帧同步纪律之前，代码最容易自然滑向的形态。

### 5.4 纹理系统：静态图集配传统绑定 vs 动态图集配 bindless

两边的纹理方案正好是一对教科书级的自洽对照：

- **`frenderer`（静态图集 + 传统绑定）**：启动时调用 `build_rgba32_texture()` 加 `chinese_full()` 把整套中文字库一次性烘焙成一张大贴图并上传，运行期再也不变；绘制时用 `TextureId` 查描述符集并逐次重绑。图集不动，传统绑定就不会遇上频繁改描述符集的麻烦。
- **`ash_renderer`（动态图集 + bindless）**：字体图集按需增长、预热期连续换了 13 代，但每次换代只是在常驻表里多占一个新槽、推送常量里换一个 `u32` 编号，整帧 `set 0` 一次都没重绑过。将来往界面里塞几十张预览缩略图，绑定开销也完全不涨。

两套组合各自内部自洽；真正难受的是混搭——如果用传统绑定去伺候频繁换代的动态图集，每换一代都要折腾描述符集的重新分配与同步。

### 5.5 坐标系翻转与颜色混合：两个细节说明“必须核对上游源码”

- **Y 轴翻转**：`frenderer` 在 CPU 侧通过 64 字节正交矩阵直接把 Y 轴翻过来；本项目只传 16 字节参数，在着色器公式里换算坐标，再由 `naga` 的 `ADJUST_COORDINATE_SPACE` 完成翻转。两边都守住了“整个链路里 Y 轴恰好翻转一次”的原则，只是把活放在了不同位置。
- **颜色混合（Blend）公式不同，但两边都对**：`frenderer` 用 `SRC_ALPHA / ONE_MINUS_SRC_ALPHA`，因为 Dear ImGui 输出的顶点颜色是**非预乘 Alpha**；本项目用 `ONE / ONE_MINUS_SRC_ALPHA`（直接对照 `egui-wgpu` 源码确认），因为 `egui` 输出的顶点颜色是**已预乘 Alpha**。源数据契约差半格，混合公式就得跟着差半格才能配平——这类公式绝不能凭经验乱套，必须直接核对 GUI 库官方后端的源码。
