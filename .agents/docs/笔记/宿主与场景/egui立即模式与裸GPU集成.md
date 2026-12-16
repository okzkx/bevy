# egui 立即模式与裸 GPU 集成

在 125% 系统缩放的 Windows 屏幕上，我们曾遇到过一个非常隐蔽的假通过：自动化测试脚本按目标坐标模拟点击，界面响应正常，截图坐标读数也对得上；结果换真人上手拿鼠标点，所有按钮全部点偏。后来查清楚原因：脚本进程没有声明 DPI 感知，操作系统把注入坐标、光标回读坐标和窗口截图统一按 `÷ 1.25` 虚拟缩小了。测试和验证这两把尺子同方向缩了同一个比例，在自动化闭环里把偏差互相抵消了，而真人鼠标和屏幕真实像素那边并没有抵消。

这个踩坑把 egui 裸接 Vulkan 渲染器最容易出问题的地方暴露得很彻底。egui 是典型的立即模式 GUI（Immediate Mode GUI），每帧重跑一遍界面代码，只产出这一帧想画什么，而跨帧状态全部保存在 `Context` 里；与此同时，egui 全程使用逻辑点（points），GPU 渲染和窗口像素使用物理像素，两者之间全靠 `ppp`（`pixels_per_point`，一个逻辑点折合多少个物理像素）这条换算链衔接。

**egui 每帧重建的是界面声明而不是状态；把它接进没有 `wgpu` 后端的裸 GPU 渲染器，本质是自己补齐输入转换桥、pass 驱动和 GPU 绘制后端三件事，并严格守住逻辑点与物理像素的换算边界。**

## 1. 立即模式模型：界面声明每帧重跑，状态记忆常驻 Context

立即模式 GUI 的核心特点是：业务代码每帧从头执行一遍，按当前数据声明“这一帧要显示哪些窗口、按钮和滑条”，并不在外部维护一棵长期存在的控件树。所有跨帧需要记住的信息，都由 egui 的全局状态容器 `Context` 按控件 ID（widget ID）默默保管。

每帧与 egui 的一次交互是一组配对调用：`ctx.begin_pass(RawInput)` → 执行 UI 构建代码 → `ctx.end_pass()` 返回 `FullOutput`（这一轮完整的 begin/end 就叫一个 pass）。在 pass 之外无法创建或查询控件。`FullOutput` 里最重要的三样东西是：

- `shapes`：这一帧要画的图形列表（`ClippedShape`），此时还是**尚未拆成三角形**的抽象形状；把形状拆成三角形顶点和索引的过程叫镶嵌（`tessellate`），归绘制阶段负责。
- `textures_delta`：字体图集或用户贴图在这一帧发生的增删改记录。
- `pixels_per_point`：本次排版所用的缩放系数。

![立即模式：声明每帧重跑，记忆常驻 Context](../_assets/egui-immediate-mode-model.png)

所以，“每帧重建”重建的只是声明。你看到的拖动流畅、面板记住位置、按钮响应长按，其实是**每帧重跑的声明 + Context 里常驻的记忆**叠加出来的。`Context` 按控件 ID 记住的内容包括：

- **窗口几何状态**：被用户拖到哪了、有没有折叠，业务代码完全不需要自己存。
- **上一帧的控件尺寸**：布局排版读取的是上一帧测出的尺寸，尺寸变动通常在下一帧收敛；点击命中测试同样基于上一帧布局，因此天然有一帧滞后。
- **交互状态机**：鼠标按下的起点、判定单击还是拖拽所需的计时和位移。
- **过渡动画状态**：例如窗口淡入淡出的起始时间。

如果某个控件不再被声明，它留在 `Context` 里的记忆会在延迟若干帧后才回收（具体帧数随 egui 版本变化）。

正因为状态都常驻着，立即模式每帧真正重复花的成本只有三项：**重跑 UI 代码（pass 求值）、把形状拆成三角形（`tessellate`）、把顶点写入每帧轮转的动态缓冲**。字体图集则是“用到新字符才增长、长完就长期驻留”的资源，稳态下零上传。

> 版本说明：下文涉及 egui 内部实现细节（例如 `0.36` / `epaint 0.36.2`）处均标注了“版本相关”，升级 egui 大版本时需重新核对。

## 2. tessellate 输出的顶点坐标在逻辑点域，ppp 只参与三件事

很多人在手写着色器时都会猜错一个问题：调完 `ctx.tessellate(shapes, ppp)` 后，拿到的顶点坐标到底乘过 `ppp` 没有？

翻开源码（`epaint 0.36.2` `tessellator.rs`，版本相关）就能确认：**顶点位置原封不动保留在逻辑点域（points），从来没有乘过 `ppp`**。`ppp` 在镶嵌过程里只进三处：决定字形按多高清晰度栅格化、把边缘坐标对齐到物理像素网格（`round_to_pixels`），以及缩放小圆盘的细分精度。

因此，顶点着色器做归一化坐标换算 `pos * 2.0 / screen_size - 1.0` 时，分母 `screen_size` 必须和顶点处于同一个单位域，也就是**逻辑点尺寸 `物理分辨率 ÷ ppp`**。最有力的佐证是官方 `egui-wgpu` 后端里的同位字段——它的 Uniform 名字就直白地叫 `screen_size_in_points`，取值正是 `size_in_pixels / ppp`。遇到这类“上游库有没有替我做换算”的疑问，最稳妥的查证顺序是：先看官方后端的同位字段名 → 再通读上游源码 → 最后写色块探针实测，不要靠猜。

一旦单位域传错了，症状只有两种，方向正好相反：

| 传给着色器的 `screen_size`（以 `ppp = 1.25` 为例） | 实际画到屏幕上的位置 | 肉眼与交互症状 |
|---|---|---|
| `物理分辨率 ÷ ppp`（逻辑点，正确） | `pt × 1.25` | 画面和点击完全重合 |
| `物理分辨率`（误传像素值） | `pt × 1.0`（等于正确位置的 0.8 倍） | 整个 UI 缩到左上角；点击判定区没动，鼠标要点在画面右下方 ×1.25 的空处才能点中 |
| `逻辑点 ÷ ppp`（重复除了两次） | `pt × 1.5625` | 整个 UI 过度放大并超出屏幕边缘 |

最清晰的做法是把三个坐标域划清楚，各自吃各自的数据，谁都不要替别人乱换算：

- **egui 布局与命中域**：`screen_rect` 和传入 egui 的光标坐标，全部用**逻辑点**（窗口物理像素 ÷ `ppp`）。
- **镶嵌输出域**：`tessellate` 产出的顶点坐标，仍是**逻辑点**。
- **GPU 渲染目标域**：swapchain（交换链）分辨率、viewport（视口）和 scissor（裁剪框），全部用**物理像素**。逻辑点到物理像素的换算只发生在两处：一是传给着色器的 `screen_size` 分母（`物理尺寸 ÷ ppp`），二是把 egui 的裁剪框换算成 Vulkan scissor 时的 `clip × ppp`。

![points 域与物理像素的双域换算链](../_assets/egui-points-physical-domain-chain.png)

## 3. DPI 换算链与自动化测试为什么会“假通过”

把窗口系统算进来，一条完整的坐标换算链是：

**逻辑点（egui 全程）→ 乘以 `ppp` → 物理像素（swapchain / viewport / scissor）→ 窗口客户区屏幕坐标（Windows 含标题栏和边框偏移的 Win32 换算）**。

应用自己的输入链路天然是自洽的：宿主从窗口拿到逻辑坐标直接喂给 egui，与布局域完全一致。开头提到的假通过，出在**外部测试和截图脚本**那一侧：如果脚本进程没有声明 DPI 感知，Windows 会把 `SetCursorPos`、`GetCursorPos`、`GetClientRect` 和 `PrintWindow` 全部按系统缩放比（比如 125% 时除以 1.25）虚拟化。结果脚本以为自己点在 `(x, y)`，其实发到了偏出 ×1.25 的真实像素上，而截图读回来的画面也缩了同样倍数，两处错误恰好互相抵消，测试全绿但真人用着全偏。

避开这个陷阱的办法很简单：

- 自动化脚本启动时第一时间调用 `SetProcessDpiAwareness(2)`（Per-Monitor DPI Aware）。
- 所有尺寸读数都写清来源（是 `PrintWindow` 抓图尺寸还是 swapchain 真实分辨率）。
- 需要标定真实缩放比例时，直接在已知逻辑点位置画一块测试色块并量它的像素坐标，比靠猜控件位置可靠得多。

## 4. 裸接 Vulkan 的架构分工与插件钩子陷阱

不经过 `wgpu` 把 egui 接进自研 Vulkan 渲染器，需要自己补齐三块功能：**输入转换桥**（相当于 `egui-winit`）、**pass 驱动与状态管理**、**GPU 绘制后端**（相当于 `egui-wgpu`）。

在步骤 13 全仓重构之后，`ash_renderer` 把这三块按依赖分层拆得非常干净：

- **CPU 侧完全放在 `ash_renderer/src/overlay/`，零 `ash::vk` 依赖**：
  - `framework/egui_input.rs` 负责输入转换桥；
  - `framework/ui.rs` 负责 `OverlayPlugin`、`run_egui_pass` 和输入仲裁发布；
  - `framework/paint.rs` 负责维护 CPU 侧图集镜像 `AtlasMirror`、执行 `tessellate` 与缓存绘制流 `UiStream`，产出纯 CPU 的绘制描述 `UiPaint`；
  - `tool_window/` 和 `widgets/` 负责具体的调试窗口和右上角坐标轴指示器。
- **GPU 侧完全封装在 `ash_renderer/src/render/passes/overlay/` 里的 `OverlayGpu`**：
  - `overlay_gpu.rs` 对外只暴露纯 Rust 的字节切片和数组接口，隐藏全部 Vulkan 句柄；
  - `passes/overlay_pipeline.rs` 负责无深度附件的 UI 图形管线（`VUID-08913` 要求深度附件格式必须为 `UNDEFINED`）；
  - `resources/ui_vertex_ring.rs` 负责每帧轮转的动态顶点与索引缓冲环（单顶点 20 字节）；
  - `resources/atlas_gpu.rs` 负责把字体图集和用户贴图整张上传到 bindless 纹理表，并用延迟回收队列等待在飞帧用完旧贴图后再释放。
- **帧编排桥接在 `ash_renderer/src/driver/render_loop/prepare/overlay.rs`**：`create_overlay_draw` 在录制主帧前调 `overlay::paint_overlay`，拿到 `UiPaint` 和本帧槽的顶点缓冲句柄，交给 `record_frame` 叠画到后处理结束后的 swapchain 颜色附件上。

### 4.1 输入转换桥要守住的三件事

- **重建事件先后顺序**：egui 不直接碰操作系统窗口，只消费单条事件流 `RawInput.events`。宿主如果把鼠标移动、按键、滚轮分别存进不同队列，转换桥必须保证**指针移动排在按键之前**，让按下事件带着本帧最新光标位置；否则按键会用到上一帧旧坐标，第一帧甚至会被直接丢弃。
- **修饰键走状态快照**：egui 0.36 的 `RawInput` 没有顶层 `modifiers` 字段，修饰键状态随各事件附带，变化时由转换桥补发 `ModifiersChanged`（版本相关）。
- **缩放系数走单独设置**：`ppp` 不放进 `RawInput`，而是在每帧 `begin_pass` 之前调用 `ctx.set_pixels_per_point(ppp)`；`screen_rect` 填窗口的逻辑点尺寸。

### 4.2 裸调 begin_pass / end_pass 会漏掉默认插件钩子

直接调用 `begin_pass` / `end_pass` 和官方推荐的 `run_ui` 闭包 API 之间，有一处很容易踩中的行为差异（egui 0.36，版本相关）：egui 内置的一些默认插件（如 `LabelSelectionState` 文字拖选状态、回调插件、拖放插件）的逐帧钩子 `on_begin_pass` 和 `on_end_pass`，只在 `run_ui` 闭包路径里才会被自动驱动，裸调 `begin_pass` / `end_pass` 根本不会执行它们。

漏跑的直接后果是：`LabelSelectionState.is_dragging` 在用户第一次拖选文字置为真之后，唯一的清零点就在 `on_end_pass` 里，于是它永远不会清零——以后松开鼠标滑过界面，文字选区还会一直跟着光标乱跳。

解决方法很轻，不需要改上游源码：在 `overlay/framework/ui.rs` 里照着 `run_ui` 的做法，建一个临时的空根 `Ui` 当钩子宿主，通过公开 API `ctx.plugin_opt::<LabelSelectionState>()` 在构建窗口前手动调一次 `on_begin_pass`，在 `end_pass` 前再补调一次 `on_end_pass` 即可。

## 5. 多 pass 可见性机制，以及为什么现行代码改回了单 pass

在 egui 0.36 中，`begin_pass` / `end_pass` 可以成对连续调用多次，早期我们曾把“工具窗口面板”和“右上角坐标轴指示器”拆成同一帧内的两个 pass，结果触发了一个诡异现象：拖动相机时面板变成半透明残影，停下来才恢复清晰。

原因出在 egui 的**窗口可见性记录按 pass 刷新，而不是按帧刷新**。每次结束一个 pass，egui 都会把“本 pass 画过哪些窗口”刷新到 `visible_areas_last_frame`。如果第二个子 pass 只画坐标轴指示器、不画工具窗口，工具窗口就会从记录里消失，接下来就会发生连锁反应：

1. 下一次面板 pass 启动时，`Area::begin` 发现这个窗口上一 pass 没出现过，以为它是“刚刚新打开的窗口”，于是重置它的出现时间戳。
2. `Area::content_ui` 自动套上**淡入动画**（约 0.08 秒，版本相关），输出一组低透明度的图形。
3. 淡入动画还会反过来请求下一帧继续重绘，导致每一帧都在重新淡入，面板全程半透明；直到相机停下不再插子 pass，连续几次面板 pass 熬过淡入时间后才恢复不透明。

如果确实要在同一帧跑不重画既有窗口的子 pass，修复方法是：面板 pass 结束时记下画过的层 ID，子 pass 启动后用公开 API `Areas::move_to_top` 把这些层补记为“本 pass 可见”，避免淡入重置。

![多 pass 可见性记录：子 pass 漏记导致淡入重置](../_assets/egui-multi-pass-visibility.png)

不过，**后来在实机交互里我们又发现了一个更根本的硬约束**：在同一个 `egui::Context` 上一帧跑两次 pass 时，后跑的 gizmo 子 pass 收尾做的命中测试（hit-test）会覆盖掉前一个面板 pass 的控件悬停和点击状态，导致工具面板上的按钮和滑条经常点不中。因此，`ash_renderer` 现行代码（`overlay/framework/ui.rs`）已经明确改为**每帧严格只跑一个 pass**：坐标轴指示器、工具窗口和加载弹窗在同一次 `begin_pass` / `end_pass` 里一起画完，彻底根除了多 pass 引发的淡入与命中冲突。

## 6. 输入仲裁与“鼠标松开丢失”问题

当窗口里同时有 3D 场景漫游和调试面板时，必须有一条清晰的规则决定“这次鼠标拖拽归面板还是归 3D 相机”。

在裸调 `begin_pass` / `end_pass` 的用法下，egui 常见的两个查询方法都会失效（0.36 版本相关）：

- `is_pointer_over_egui()` 判断背景层时依赖一个只在 `run_ui` 闭包里写入的字段，裸集成下永远走兜底分支、**永远返回 `true`**，直接把 3D 场景操作锁死。
- `wants_pointer_input()` 的结果会随着本系统和 egui pass 的执行顺序前后漂移。

因此 `ash_renderer` 的做法（`overlay/framework/ui.rs` 的 `publish_pointer_capture`）是改用公开 API `ctx.layer_id_at(光标坐标)`：直接询问这个像素最顶上是哪一层，只要不是 `Background` 层，或者 `ctx.egui_is_using_pointer()` 正在拖拽面板控件，就把 `PointerCapture::over_ui` 标为真，让相机控制避让。这个结果最多滞后一帧，对于调试界面完全无感。

另一个常见问题是**鼠标按住控件拖出窗口外松开，面板从此永久卡在“按下状态”**。原因是指针离开窗口客户区时，`winit` 会发出 `CursorLeft` 事件；如果输入桥看到光标不在窗口内就跳过按键事件，松开（Release）事件就会被直接丢掉。而 egui 收到 `PointerGone` 时**故意不清空按键状态**（为了支持拖着滑条拉出窗口外还能继续拖），窗口失去焦点时同样收不到 Release。

解决办法是在输入转换桥里维护一份“已上报按下的按键记录”：

- 凡是已经告诉 egui 按下的键，松开时必须补发对应的 Release 事件。
- 光标移出窗口时，不要清空最后记录的光标坐标，用最后有效坐标作为补发松开事件的落点。
- 窗口失去焦点时，统一把所有还没松开的按键一次性补发 Release 清零。

## 7. 字体图集、用户贴图与 TexturesDelta 消费纪律

egui 的字体图集（`TextureId::Managed(0)`）由 CPU 侧的 `TextureManager` 维护，**只有在第一次用到新字符、或者图集装满触发扩容重排时才会变化**（版本相关），变化通过 `FullOutput.textures_delta` 给出：可能是局部矩形补丁（`pos: Some([x, y])`），也可能是整张新图（`pos: None`）。面板里的常用字都进图集后，稳态下 `textures_delta` 每帧都是空的，零 GPU 上传。

处理 `textures_delta` 有一条必须遵守的纪律：**在 pass 结束的当下就把增量立刻合并进 CPU 侧的 `AtlasMirror`，然后当场调用 `delta.clear()`，绝不把 `TexturesDelta` 留到跨帧或下一个系统。** 原因有两个：

1. `TexturesDelta` 在 `Drop` 时带检查，如果没清空就销毁会直接 panic。
2. 当窗口最小化或跳过渲染帧时，`Update` 里的 egui pass 仍可能运行，但绘制阶段不会跑。如果把增量暂存在跨帧变量里，下一帧直接覆盖就会把漏掉的字形补丁冲没，窗口恢复后文字就会静默花屏。

在现行实现里，`AtlasMirror` 还同时托管了用户贴图（`TextureId::Managed(n > 0)`，例如实体树缩略图）：

- 对跨帧积压的同一张用户贴图更新只保留最新一份；如果某张贴图在还没来得及上传到 GPU 之前就被要求释放，直接抵消掉待上传记录，防止最小化期间白白泄漏显存槽位。
- 在绘制阶段 `paint_overlay`（`overlay/framework/paint.rs`）里，先上传新增的用户贴图和版本号领先的字体图集（统一由 `OverlayGpu` 整张上传到 bindless 新槽，旧图进延迟回收队列等在飞帧和上传票据都完成后再释放），再组装本帧的绘制命令，**最后才执行 `user_frees`**——因为 egui 约定本帧的 `shapes` 可能仍在引用即将被释放的贴图，必须画完再回收。

## 8. 混合公式契约：别凭感觉照搬 Dear ImGui

egui 输出的顶点颜色是**预乘 Alpha 的 sRGBA**（已经在 gamma 空间里把 RGB 乘上了 Alpha），官方 `egui-wgpu` 后端对应的混合状态是（0.36.2，版本相关）：

- Color 混合因子：`src = ONE`，`dst = ONE_MINUS_SRC_ALPHA`
- Alpha 混合因子：`src = ONE_MINUS_DST_ALPHA`，`dst = ONE`

而 `Dear ImGui` 的顶点颜色是**非预乘**的，它的官方 Vulkan 后端用的是 `SRC_ALPHA / ONE_MINUS_SRC_ALPHA`。两者都对，但不能混用——一旦把 ImGui 的公式套到 egui 上，半透明阴影和文字边缘就会明显发黑或发虚。所以接入任何 GUI 库时，混合公式必须直接核对它的官方后端源码，不能凭经验套用。

贴图格式方面，图集使用线性读取的 `R8G8B8A8_UNORM` 搭配线性采样器；输出到 sRGB swapchain 时，着色器里把颜色转到线性空间、在线性空间做混合，最后由渲染目标硬件统一做一次 sRGB 编码。

## 9. 属性面板每帧回写时，小心欧拉角多分支跳变

调试面板里的数值拖拽框很常见一种写法：每帧从场景读取当前值快照填进控件，用户在控件上拖动产生增量后再写回场景。对平移和缩放这么写完全没问题，但对**旋转欧拉角**会直接引发闪烁和数值跑飞。

原因在于四元数到欧拉角的分解不是唯一的（多分支表示）：当你把某个轴拖过 ±90° 或 ±180° 边界时，`to_euler` 会突然跳到另一组等价的欧拉角分支，把另外两个轴翻转 ±180°；下一帧控件又把“旧分支里累加出来的角度”和“新分支读回来的另外两个轴”拼在一起写回四元数，结果拼出错误朝向，下一帧再次跳变，形成剧烈闪烁（甚至界面显示 48°、实际转到了 132°）。

通用的修复方法很干净：**在用户按住拖拽期间冻结同一组欧拉角分支**——按下那一帧缓存整组 `(pitch, yaw, roll)`，拖动过程中只改正在拖的那个分量，松手后再作废缓存、重新从四元数同步。只要遇到“控件保存局部状态 + 每帧从外部快照回写”的设计，都要先问一句：这个物理量存不存在多分支表示？欧拉角存在，平移、缩放和直接编辑的四元数不存在。

## 10. 按需重绘门控与绘制流缓存

调试面板大多数时间是静止的，完全没必要每帧重跑一遍 UI 代码、重新镶嵌、再拷贝一遍顶点缓冲。`ash_renderer` 在两处做了按需跳过：

### 10.1 Update 侧按需运行 egui pass

`overlay/framework/ui.rs` 里的 `run_egui_pass` 只在确实需要刷新界面时才启动 pass，触发条件对应每一类真实变化：

- 首帧（确保界面建立出来）；
- 定时快照到期（例如每 0.5 秒更新一次 FPS 统计）；
- 窗口尺寸或 `ppp` 发生变化；
- egui 自己请求立刻重绘（pass 结束时检查 `repaint_delay == 0`，保证悬停渐变、光标闪烁、动画不会因为跳过帧而卡住）；
- 资产加载弹窗处于活跃态，或工具窗口依赖的监控/配置状态发生变化；
- 坐标轴指示器开启且相机旋转或方向光姿态发生变化；
- 与面板相关的输入事件：**鼠标移动只有在悬停在 UI 层上时才触发面板重跑**，在 3D 场景空白处晃动鼠标漫游不会白白拉起面板。

跳过帧期间收到的事件会暂存进积压队列，等下一次真正跑 pass 时按原顺序一次性喂给 egui；并在跳过后的第一帧补发一次当前光标坐标，保证鼠标移入或移出面板时悬停高亮不会冻在旧位置。

这套门控有两条必须配合的纪律：

- **不要每帧无条件覆写资源**：如果某个系统每帧都把相同数值重新 `insert` 进一个被门控监听的 `Resource`，Bevy 的 `Changed` 标记就会每帧变真，按需门控立刻形同虚设。每帧必须推进的计时器或采样统计（如 `tick_snapshot`）要放在门控外面照常跑，pass 内部只读快照。
- **按代数复用镶嵌和顶点流，不做逐图形比对**：`ClippedShape` 直接持有图形数据，逐项比对成本极高（egui 官方源码注释也明确不建议做）。我们给 `EguiFrame` 维护递增的 `generation`（代数）：只要没跑新 pass，代数就不变，`paint_overlay` 直接复用上一次的 `tessellate` 网格；进一步，`paint_overlay` 还会按 `(panel.generation, slot_gen, screen_px, ppp)` 缓存摊平好的 `UiStream`，并给每个帧槽记录 `slot_written_rev`，静止帧连动态顶点/索引环的 CPU 拷贝都会直接跳过。

## 来源

- [egui裸接ash讲解：输入桥、pass与GPU后端](../../开发步骤/3-静态取数链路/3.7-egui调试GUI/egui裸接ash讲解：输入桥、pass与GPU后端（兼frenderer-Dear-ImGui对照）.md)（三块集成职责、pass 模型、图集驻留、混合公式与 Dear ImGui 对照）
- [UI点击偏移订正讲解：tessellate顶点域、push尺寸域与DPI测量假阳性](../../开发步骤/3-静态取数链路/3.7-egui调试GUI/UI点击偏移订正讲解：tessellate顶点域、push尺寸域与DPI测量假阳性.md)（逻辑点域验证、三类坐标域与 DPI 虚拟化假通过）
- [3.7-施工计划：输入桥、图集镜像与overlay管线](../../开发步骤/3-静态取数链路/3.7-egui调试GUI/3.7-施工计划：输入桥、图集镜像与overlay管线.md)（API 约定、混合判据、图集镜像设计）
- [3.9.1-3.9.2-鼠标摄像机控制施工记录](../../开发步骤/3-静态取数链路/3.9-鼠标摄像机控制/3.9.1-3.9.2-鼠标摄像机控制施工记录：左键环绕、滚轮推拉与egui层仲裁门.md)（`wants_*` 失效与 `layer_id_at` 仲裁方案）
- [3.10.1-实体层级树施工记录](../../开发步骤/3-静态取数链路/3.10-egui实体层级树/3.10.1-实体层级树施工记录：独立窗口struct、总控窗口与相关实体过滤.md)（按键松开丢失修复、默认插件钩子补跑）
- [7.8.1-7.8.3-egui按需求值施工记录](../../开发步骤/7-大型正式场景/7.8-egui按需求值/7.8.1-7.8.3-egui按需求值施工记录：基线取证、两层节拍化与交互零回退.md)（多 pass 可见性机制、按需触发条件与事件积压）
- [4.6.1-4.6.2-实测缺陷修复施工记录](../../开发步骤/4-可靠增量链路/4.6-实测缺陷修复/4.6.1-4.6.2-实测缺陷修复施工记录：注释清扫与拖拽旋转闪烁.md)（拖拽旋转欧拉角分支冻结）
- 现行源码核对（步骤 13 收官）：`ash_renderer/src/overlay/framework/{ui.rs,paint.rs}`、`ash_renderer/src/render/passes/overlay/overlay_gpu.rs`、`ash_renderer/src/driver/render_loop/prepare/overlay.rs`
