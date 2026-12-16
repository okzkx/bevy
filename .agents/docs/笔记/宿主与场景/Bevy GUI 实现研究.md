# Bevy GUI 实现研究：布局、渲染、交互三层链路

打开 Bevy 仓库里的示例 `examples/ui/styling/gradients.rs`，你会看到一个很轻巧的界面：一个按行列自动排布的渐变色画廊、一排切换按钮、几行说明文字，还带鼠标悬停高亮和点击响应。有意思的是，示例本身既没有手写鼠标坐标判断，也没有自己算文字换行，整套交互却能正常运转。这说明在看不见的地方，布局、绘制、点击命中三条链路已经被引擎默默接通了。

这篇笔记顺着这个示例往下拆，回答一个核心问题：Bevy 0.20 的原生 GUI 到底是怎么把“写样式 → 算布局 → 画到屏幕 → 响应点击和键盘”串起来的，以及它对我们自研 `ash_renderer` 有哪些可借鉴之处。

**Bevy 原生 GUI 是一套基于 ECS 实体树的保留模式（retained mode）界面系统：样式、布局结果、绘制顺序和点击命中全都是 ECS 组件，由各阶段系统按需更新，而不是像 egui 那样每帧从头重建整套界面声明。**

在 Bevy 0.20 中，这套 UI 被拆成了三个核心 crate（Rust 的代码包）：`bevy_ui` 负责样式与布局计算，`bevy_ui_render` 负责渲染线程里的全部 GPU 工作，`bevy_ui_widgets` 负责无样式交互控件；再加上 `bevy_text`（文字排版）、`bevy_picking`（统一命中管线）和 `bevy_input_focus`（键盘焦点），共同组成完整体系。

## 1. 六个 crate 如何分工，以及一帧内的执行顺序

以下源码位置均核对自本仓库 Bevy 0.20.0-dev 的 `crates/bevy_ui*`、`bevy_text`、`bevy_picking` 和 `bevy_input_focus`。

### 1.1 六个 crate 的职责与单向依赖

| crate | 核心职责 | 关键依赖 |
|---|---|---|
| `bevy_ui` | 定义 `Node` 样式组件、对接 taffy 布局引擎、维护 `ComputedNode` / `UiStack` / `CalculatedClip` 等计算结果、提供 `Text` / `ImageNode` 基础节点、实现 UI 命中后端和 AccessKit 无障碍同步 | `taffy` 0.14（纯 Rust 的 flexbox/grid 布局引擎）、`bevy_text`；**不依赖 `bevy_render`** |
| `bevy_ui_render` | 承担 RenderApp 里的提取（extract）、排队（queue）、准备顶点（prepare）与绘制（draw），包含五套渲染管线（普通 UI、渐变、阴影、九宫格、自定义材质）、CPU 裁剪与合批 | `bevy_ui`、`bevy_text`、`bevy_sprite_render` / `bevy_render` |
| `bevy_ui_widgets` | 提供 17 个**不带外观样式**的交互控件（按钮、滑条、复选框、输入框等），用全局观察者（observer）把点击转为 `Activate` / `ValueChange` 事件 | `bevy_ui`、`bevy_picking`、`bevy_input_focus`、`bevy_a11y` |
| `bevy_text` | 用 `parley` 排版、用 `swash` 把字形光栅化成位图、管理动态字形图集，输出 `TextLayoutInfo` | `parley` 0.11、`swash` 0.2.6；**不依赖 `bevy_ui` 和 `bevy_render`** |
| `bevy_picking` | 统一命中测试框架：管理指针实体、定义后端接入协议、计算悬停表，并发出 17 类指针事件 | 独立 crate；UI 通过 feature 接入 |
| `bevy_input_focus` | 维护 `InputFocus` 资源、沿层级冒泡分发 `FocusedInput<M>` 键盘事件，支持 Tab 键导航 | 独立 crate |

它们的依赖方向非常干净：`bevy_ui_widgets` 依赖 `bevy_ui`，`bevy_ui` 依赖 `bevy_text`；负责画图的 `bevy_ui_render` 独立在渲染侧，只被应用层装配进来。平时写游戏不需要手动注册这些插件，`DefaultPlugins` 已经把 `UiWidgetsPlugins`（`bevy_internal/src/default_plugins.rs:100`）和 `bevy_picking` 插件默认装好了，这也是 `gradients.rs` 没写一行 picking 注册代码却能收到 `PointerOver` 的原因。

### 1.2 一帧内 UI 系统的时间线

```text
First        picking::input   读取 WindowEvent，转为 PointerInput 写给指针实体
PreUpdate    InputFocus       dispatch_focused_input 把键盘输入包成 FocusedInput<M> 向上冒泡
             ProcessInput     PointerInput::receive 更新指针位置和按键状态
             Backend          bevy_ui::ui_picking 算命中，输出 PointerHits（读上一帧布局）
             Hover            generate_hovermap → pointer_events
                              发出 PointerOver / Click / Drag 等事件（同时走 observer 和消息队列）
Update → PostUpdate 之间
             SpawnScene       解析并实例化 bsn! 声明式场景
PostUpdate   UiSystems 链（bevy_ui/src/lib.rs:157-168）：
             Prepare          propagate_ui_target_cameras 解析目标相机、缩放与视口
             → Propagate      层级传播 ComputedUiTargetCamera 与 RenderTargetInfo
             → Content        measure_text_system 在文本变化时生成尺寸测量器
             → Layout         ui_layout_system：同步 Node 到 taffy → 计算布局 → 写回组件
             → Clipping       update_clipping_system 传播溢出裁剪矩形
             → PostLayout     text_system 生成最终字形列表，同步无障碍信息
             UiSystems::Stack ui_stack_system 计算全局绘制顺序 UiStack
RenderApp    15 个变更驱动的 Extract 系统 → queue_uinodes → 排序
             → prepare_uinodes（CPU 裁剪、生成顶点、合批）→ ui_pass（Core2d / Core3d）
```

这条时间线里有两处时序差需要留意：

- **交互命中读的是上一帧布局**：`ui_picking` 运行在 `PreUpdate`，读取的是上一帧 `PostUpdate` 算好的 `ComputedNode` 和 `UiStack`。如果同一帧里刚挪动了按钮位置，当帧点击还会按旧位置判断（绝大多数时候人眼感觉不到，但排查边界问题时要知道）。
- **画面渲染读的是本帧布局**：布局在 `PostUpdate` 刚算完，紧接着 `RenderApp` 就把数据抽走去画，所以画面本身不会慢一拍。

## 2. 数据结构：Node 样式组件与它自动附带的 13 个组件

### 2.1 Node 就是一张 CSS 样式表

`Node`（`bevy_ui/src/ui_node.rs:462-544`）基本照着 CSS Flexbox / Grid（弹性盒与网格布局）的字段来设计：`display`、`position_type`、`left / right / top / bottom`、`width / height / min / max`、`aspect_ratio`、`align_items / justify_content`、全套 `flex_*` 和 `grid_*`、`margin / padding / border`、`border_radius`、`row_gap / column_gap`、`overflow`、`direction`。长度值由 `Val` 枚举表示（`geometry.rs:32`），支持 `Px`、`Percent`、`Vw`、`Vh`、`VMin`、`VMax`、`Em`、`Rem`。

创建 UI 节点时，只要给实体挂上 `Node`，Bevy 会通过 `#[require(...)]`（`ui_node.rs:463-477`）自动补齐 13 个配套组件：

| 组件 | 作用 |
|---|---|
| `ComputedNode` | 存放布局算出来的宽、高、内容尺寸、边框、内边距、滚动偏移等（`ui_node.rs:33-71`）。**注意：节点在屏幕上的坐标不在这里**，而在 `UiGlobalTransform` 里 |
| `ComputedStackIndex` | 该节点在全局绘制序列 `UiStack` 中的序号，供渲染排序和命中排序共用 |
| `UiTransform`（自动附带 `UiGlobalTransform`） | UI 专用的二维仿射变换，平移支持 `Val2` 响应式单位；布局系统从根节点往下逐层累乘 |
| `ContentSize` | 挂一个可选的测量回调（measure），让 taffy 在算布局时反推文本或图片这类叶子节点有多大 |
| `BackgroundColor` / `BorderColor` | 背景填充色和四条边各自的边框色；`Outline` 是外围描边，不占布局空间 |
| `FocusPolicy` | 旧版命中机制里的阻挡策略（`Block` / `Pass`）；新版交互改用 `Pickable` |
| `ScrollPosition` | 当 `overflow` 设为滚动时，记录逻辑像素单位的滚动偏移 |
| `Visibility` | 隐藏的节点既不画也不参与点击命中 |
| `ZIndex` | 同一父节点下兄弟之间的局部层级排序（全局跨树排序 `GlobalZIndex` 不是默认附带的，需要手动加） |
| `EmSize` | 解析 `Val::Em` 单位的基准字号，文本节点由 `sync_font_size_to_em_size` 自动维护 |
| `ComputedUiTargetCamera` / `ComputedUiRenderTargetInfo` | 当前节点归属哪个相机，以及对应渲染目标的缩放系数（`scale_factor`）和物理分辨率，沿父子层级向下传播 |

`UiTransform` / `UiGlobalTransform` 采用**左上角为原点、Y 轴向下**的 2D 坐标系，和 3D 场景用的 `bevy_transform` 是完全独立的两套变换组件（`ui_transform.rs:144`、`227`）。

另外还有几个常用但不会自动附带的组件：`UiTargetCamera`（手动给根节点指定渲染到哪个相机）、`FixedNode`（忽略父节点位置，直接相对视口定位，适合做常驻 HUD）、`CalculatedClip`（沿父级继承下来的裁剪矩形链）、`OverrideClip`（打断并丢弃继承的裁剪矩形）、`Pickable`（由 `bevy_picking` 提供，控制这个节点是否挡住下层点击）。

### 2.2 渐变色组件

`BackgroundGradient` 和 `BorderGradient`（`gradients.rs:544`、`552`）内部存着 `Vec<Gradient>`，支持线性（`Linear`）、径向（`Radial`）和圆锥（`Conic`）三种渐变。每个色标 `ColorStop` 包含颜色和可选的 `Val` 位置，渐变自身还带着 `InterpolationColorSpace`（支持 11 种插值色彩空间，如 `Oklaba`、`Oklcha`、`Srgba`、`Hsla`、`Okhsla` 等），运行时可以直接切换。`gradients.rs` 里点按钮切的就是这个字段。

## 3. 布局计算：ECS 与 taffy 布局树如何双向同步

### 3.1 UiSurface：包住整棵 taffy 影子树的资源

`UiSurface`（`layout/ui_surface.rs:67-75`）是一个全局资源，里面放着三样东西：实体到 taffy 节点的映射表 `entity_to_taffy`、taffy 树本体 `TaffyTree<NodeMeasure>`，以及每个 UI 根节点对应的隐式视口节点映射。

这里的数据归属很明确：**ECS 组件是唯一数据源，taffy 树只是布局系统每帧按需同步出来的计算副本。** 调用 `upsert_node`（`ui_surface.rs:116-147`）时，已有实体只更新样式（`convert::from_node` 把 `Node` 翻译成 `taffy::Style`，其中 `Px` 乘以缩放系数、`Percent` 除以 100、`Vw / Vh` 按视口物理尺寸换算），新实体才新建叶子节点。每个 UI 根节点外面还会自动包一层宽高 100% 的隐式 Grid 视口节点（`ui_surface.rs:192-223`），这样根节点写百分比宽高时才有参照物。

### 3.2 ui_layout_system 的四个步骤

`ui_layout_system`（`layout/mod.rs:104-293`）每帧按顺序做四件事：

1. **按变更同步节点**：只检查 `Node`、`EmSize`、`ContentSize` 或渲染目标信息发生变化的实体，把变动同步给 taffy；已删除的实体通过 `RemovedComponents` 从 taffy 树里清掉。变更粒度很细——只改 `BackgroundColor` 或渐变角度不会触发 taffy 重新算布局。
2. **同步父子层级**：从 `UiRootNodes` 出发递归调用 `update_children`，把 ECS 的父子关系对齐到 taffy。
3. **执行布局求解**：对每个根节点调用 `ui_surface.compute_layout`，传入渲染目标的物理像素宽高作为约束，期间遇到文本或图片叶子时回调 `measure` 函数。
4. **写回计算结果**：`update_uinode_geometry_recursive`（`layout/mod.rs:296-522`）递归把 taffy 算出的尺寸、边框、内边距和滚动限幅写回 `ComputedNode`，同时把“布局坐标 − 父节点滚动偏移 + 中心点修正”累乘出每个节点的 `UiGlobalTransform`。

### 3.3 文本和图片怎么反推自己的宽高

在 Flexbox 布局里，文字节点往往没写固定宽高，而是“内容有多大、框就撑多大”。taffy 算到这片叶子时并不知道字有多宽，解决办法是传入测量回调（measure）：

- `ContentSize`（`measurement.rs:139-145`）持有一个 `Option<NodeMeasure>`，用 `Fixed / Text / Image / Custom(Box<dyn Measure>)` 枚举区分常见类型，省掉不必要的堆装箱。
- 文本或字体改动时，`measure_text_system`（`widget/text.rs:288-359`）调用 `bevy_text` 生成 `TextMeasureInfo` 放进 `ContentSize`；图片节点同理，由 `update_image_content_size_system` 写入图片尺寸。
- taffy 求解过程中回调 `TextMeasure::measure`（`widget/text.rs:204-276`），扣除边框和内边距后，按给定约束让 `parley` 试排一遍断行，返回最终占用的宽高。

注意：**布局阶段文本只算宽高，不生成最终字形**；真正用来画的字形数据要等到 `PostLayout` 阶段的 `text_system` 才会产出（`bevy_ui/src/lib.rs:252`、`265`）。

### 3.4 UiStack：一份排序同时给渲染和点击用

`ui_stack_system`（`stack.rs:52-135`）生成全局资源 `UiStack`，里面存着从底到顶（back-to-front）排好序的所有 UI 节点列表，并按目标相机分好区间，同时给每个节点写上 `ComputedStackIndex`。

排序规则是：先把“栈根”（没有父节点的 UI 根，以及任意挂了 `GlobalZIndex` 的节点）收集起来，按 `GlobalZIndex`、`ZIndex` 和变更次序排序，再对每棵子树按兄弟间的 `ZIndex` 做稳定排序（相同层级下后创建的在上面）。生成好以后，**渲染器从前往后读（先画底层再画顶层），点击命中系统从后往前读（先测最上层挡不挡鼠标）**——一份数据正反两用，天然保证“看见谁就点到谁”。

## 4. 界面渲染：从 UI 组件变成 GPU 顶点和圆角矩形

### 4.1 每个相机配一个像素坐标的 UI 子视图

`extract_ui_camera_view`（`bevy_ui_render/src/lib.rs:1247-1382`）会给每个 2D 或 3D 相机额外配一个子视图（`UI_CAMERA_SUBVIEW = 1`），使用左上角为原点的正交投影 `orthographic(0, w, h, 0, 0, 0, FAR)`，所以 UI 着色器里直接按像素坐标画图。主相机和 UI 子视图用 `UiCameraView` / `UiViewTarget` 互相指着。

绘制阶段 `ui_pass` 挂在 `Core2d` / `Core3d` 的后处理（PostProcess）之后、画面上采样（upscaling）之前，**直接借用主相机的颜色附件，不带深度模板附件**（`render_pass.rs:52-63`），因此 UI 永远盖在 3D 画面最上面，不参与深度测试。

### 4.2 变更驱动提取与微偏移排序

`ExtractedUiNodes`（`bevy_ui_render/src/lib.rs:407-417`）不是每帧把所有 UI 节点重抽一遍，而是记录“主世界实体 → 该实体的渲染子项”以及本帧变更集合。背景色、图片、边框、文本、渐变、阴影各自有独立的 extract 系统，只处理发生变化的实体。

到了 `queue_uinodes`（`lib.rs:2047-2109`），同一节点的不同视觉层会被拆成多个渲染项，靠 `stack_index + z_offset` 放进 `TransparentUi` 队列排序：

```text
BOX_SHADOW (-0.1) → BACKGROUND (0) → BORDER (0.01) → GRADIENT (0.02)
→ BORDER_GRADIENT (0.03) → IMAGE (0.04) → MATERIAL (0.05) → TEXT_SELECTION (0.055)
→ TEXT (0.06) → TEXT_STRIKETHROUGH (0.07) → TEXT_CURSOR (0.08) → INLINE_IMAGE (0.09)
```

这样一来，背景、边框、渐变、文字的叠放顺序完全由排序键保证，不需要靠手写绘制顺序硬撑。

### 4.3 准备阶段：CPU 多边形裁剪与带 SDF 参数的顶点

`prepare_uinodes`（`lib.rs:2116-2428`）把每个渲染项展开成顶点，写进全局缓冲 `UiMeta`，并按贴图 ID 把相邻使用同一张贴图的项合并成同一个绘制批次。这里有两个很有特色的设计：

- **裁剪全在 CPU 上做**：`clip_polygon`（`clipping.rs:16-66`）用经典的 Sutherland–Hodgman 凸多边形裁剪算法，把节点四边形依次对着 `CalculatedClip` 链里的每个裁剪矩形（带 `Affine2`，连旋转后的裁剪盒都支持）切一遍，插值出新顶点属性，输出三角扇；如果整块都被裁掉了就直接跳过。**GPU 端不需要为每个控件切换 scissor（裁剪框），着色器里也没有裁剪分支。**
- **顶点随身带着 SDF 参数**：除了常规的 `position(3)`、`uv(2)`、`color(4)`、`flags(1 u32)`，每个顶点还带着 `radius_x(4)`、`radius_y(4)`、`border(4)`、`size(2)`、`point(2)`（`pipeline.rs:58-80`），直接把圆角和边框的几何信息交给片元着色器去算。

### 4.4 用 SDF 画圆角矩形和四色独立边框

普通 UI 的着色器 `ui.wesl` 核心是一个带椭圆角的有向距离场（SDF，Signed Distance Field，用像素到图形边缘的距离直接算出形状）：`sd_rounded_box`（`ui.wesl:102-121`）根据当前像素所在象限选中对应的圆角，直边区直接取轴对齐距离，圆角区用 Taubin 椭圆近似求距离；边框区域就是“外圆角距离”和“负的内圆角距离”取较大值；边缘抗锯齿只需要一行 `saturate(0.5 - d)`，由编译宏 `ANTI_ALIAS` 控制开关。

四条边设不同颜色的做法也很务实：提取阶段会把同色边合并，不同色的非透明边各自生成一个渲染项（`bevy_ui_render/src/lib.rs:1107-1159`），着色器里用 `nearest_border_active` 判断像素离哪条边最近就上哪条边的颜色。

因为渐变、阴影、九宫格都拆成了独立管线，普通 `UiPipeline` 极其精简：只有 `group(0)`（视图 Uniform）和 `group(1)`（纹理和采样器），管线变体键 `UiPipelineKey` 只有目标格式和是否抗锯齿两个维度。

### 4.5 渐变、盒阴影、文字与自定义材质

- **渐变（`GradientPlugin`）**：是内建专用管线。CPU 在提取阶段就把线性/径向/圆锥渐变的色标位置和排序全部算好，准备阶段**为每对相邻色标生成一段独立三角形**，并把两端颜色提前转换到目标色彩空间。渐变起止点、方向、颜色和插值提示等 15 个字段全放在顶点属性里，不占额外 Uniform 缓冲。11 种插值色彩空间则对应 11 种编译期管线变体（`IN_OKLAB`、`IN_HSV` 等），渐变边框同样复用 `ui.wesl` 的圆角 SDF。
- **盒阴影（`BoxShadow`）**：同样是内建管线，片元着色器沿 Y 轴采样若干条解析高斯积分线（默认 `SHADOW_SAMPLES = 4`，用 `erf` 多项式近似）。阴影项**不做合批**，每个阴影独立一次绘制。
- **文字**：直接复用普通 `UiPipeline`，每个字形就是一张采样字形图集的四边形；文字阴影等于换个颜色再发一遍字形，下划线和删除线按排版度量生成细长矩形。
- **自定义材质（`UiMaterial`）**：允许用户通过 `AsBindGroup` 和 `MaterialNode<M>` 挂载自定义着色器并指定 `stack_z_offset`。同样**不做合批**，每个节点独立绘制，适合少量特效控件，不适合大面积铺开。

## 5. 文字系统：parley 排版、swash 光栅化与动态字形图集

Bevy 0.20 的 `bevy_text` 已经从早期的 `cosmic-text` 全面切换到了 Linebender 生态的 `parley` + `swash`（`bevy_text/Cargo.toml:44-45`）：

- **排版交给 `parley` 0.11**：`TextPipeline::update_buffer`（`pipeline.rs:72-295`）把所有文本片段（`TextSpan`）及对应的字体、字号、行高、字距、字重喂给 `parley`，做完断行和对齐。字体库底层是 `parley` 自带的 `fontique`，每个 `Font` 资产加载后都会按家族名和 `asset_id:{id}` 别名注册进全局字体集合。
- **光栅化交给 `swash`**：`update_text_layout_info`（`pipeline.rs:343-476`）遍历排版结果，按“字体 ID + 字号 + 变体 + 平滑模式”组成 `FontAtlasKey`，让 `swash` 画出字形位图，再通过 `DynamicTextureAtlasBuilder` 塞进 RGBA8 动态图集（带 2 像素边距，装满就新开一张边长不小于 512 的 2 的幂次图集）。单色字形把透明度写成“白底 + Alpha”以便着色器自由染色，彩色 emoji 直接保留原色。
- **组件与对外接口**：界面文字由根上的 `Text` 组件和子实体上的 `TextSpan` 拼起来，`FontSource` 支持资产句柄、字体家族名和 CSS 风格回退列表。布局阶段调用 `create_text_measure` 估算宽高，布局完成后输出最终的 `TextLayoutInfo`（包含字形列表、下划线/删除线度量、光标和选区矩形），其中 `run_geometry.bounds` 还顺带提供给 `ui_picking`，让点击能精确命中到某一段 `TextSpan`。

需要注意：整套链路产出的是**位图字形图集**，而不是像 Unity TextMeshPro 那样的 SDF 矢量图集，因此极大倍数缩放时边缘会发糊。

## 6. 鼠标与键盘交互：从窗口事件到按钮触发

### 6.1 指针事件的完整流向

```text
winit WindowEvent（光标移动 / 鼠标按键）
  → bevy_winit 转为 Bevy 的 WindowEvent 消息
  → bevy_picking::input（First）转为 PointerAction 发给指针实体
    （鼠标指针在启动时建好，触摸屏每个触点对应一个实体）
  → ProcessInput：PointerInput::receive 更新指针坐标与按键状态
  → Backend：bevy_ui::ui_picking 做命中测试，写出 PointerHits
  → Hover：generate_hovermap 按后端优先级和深度排序，结合 Pickable 阻挡规则算悬停表
  → pointer_events：比较前后帧悬停差量，生成 Over / Out / Enter / Leave；
    根据按下/松开/移动生成 Press / Click / Drag 系列事件
    （每类事件同时触发 observer 回调并写入 Message 队列）
  → 控件的全局 observer 响应后发出 Activate / ValueChange → 用户自己的 observer 收到
```

`bevy_picking` 的扩展设计非常轻：**后端不需要实现任何 trait，只要写一个往 `PointerHits` 发消息的系统就算一个后端**（`bevy_picking/src/lib.rs:122-134`）。3D 网格、UI 面板、窗口兜底各自都是一个后端，其中 UI 后端把顺序设为 `camera.order + 0.5`，保证永远压在 3D 物体前面。UI 命中测试按 `UiStack` 逆序从最顶层往下找，用和圆角 SDF 同款的 `ComputedNode::contains_point` 加上裁剪盒判断，碰到 `Pickable.should_block_lower` 为真就立刻停止向下穿透。

### 6.2 按钮怎么发出 Activate 事件

以 `bevy_ui_widgets/src/button.rs` 为例，一次点击的流转很直白：

1. `bevy_picking` 发出 `PointerPress`，全局观察者 `button_on_pointer_down` 给按钮实体插入 `Pressed` 组件。
2. 鼠标松开产生 `PointerClick`，`button_on_pointer_click` 检查按钮正处于按下且未禁用状态，触发 `Activate { entity }` 事件。
3. 业务代码通过 `entity.observe(|_ev: On<Activate>| ...)` 或全局 `add_observer` 接到通知。
4. 键盘操作走同一套出口：焦点在按钮上时按下 Enter 或 Space，`On<FocusedInput<KeyboardInput>>` 同样会发出 `Activate`。

### 6.3 键盘焦点、无障碍与正在退场的旧体系

- **键盘焦点**：`bevy_input_focus` 用 `InputFocus` 资源记录当前获得焦点的实体，`dispatch_focused_input` 把键盘消息包成 `FocusedInput<M>`，沿着 `ChildOf` 父子链从焦点实体一路向上冒泡。点击时由 `click_to_focus` 切换焦点，Tab 键导航则由 `TabGroup` 和 `TabIndex` 控制。
- **无障碍（Accessibility）**：控件自带 `AccessibilityNode`，`bevy_ui` 的 `AccessibilityPlugin` 把位置、文字和状态同步到 `AccessKit`，最后由 `bevy_winit` 桥接给操作系统的读屏与辅助功能 API。
- **旧版交互仍在共存**：`ui_focus_system`（`bevy_ui/src/focus.rs:172-365`）目前仍默认跑在 `PreUpdate` 维护旧的 `Interaction` 组件，但 `Interaction` 已经标了弃用，注释写明等待移除。新代码统一走 `bevy_picking` 加上 `Hovered` / `Pressed` 组件。

## 7. 无样式受控控件与 bsn! 声明式场景语法

### 7.1 bevy_ui_widgets：把交互逻辑和外观拆开

`bevy_ui_widgets` 在文档里把立场说得很清楚：**控件本身不私藏业务状态，只负责把用户操作翻译成 `ValueChange<T>` 事件，由应用决定要不要改状态**——和前端 React 的受控组件思路一致（只有无状态的 `Button` 和自管光标编辑态的 `TextInput` 是例外）。

这 17 个控件（按钮、复选框、滑条、滚动条、滚动区、输入框、列表、菜单、对话框、模态框、单选、标签页、树、气泡、数字框、分栏、拖拽代理）全都是“状态组件 + 默认附带的几何与无障碍组件 + 全局观察者”，本身不带任何配色和圆角。外观要么由开发者自己写 `Node` 样式，要么直接套官方主题层 `bevy_feathers`。所有全局观察者都会在消费掉事件后调用 `event.propagate(false)` 阻止继续向上冒泡。

### 7.2 bsn!：用 Rust 代码写声明式 Prefab

`bsn!` 是一个过程宏（`bevy_scene/macros/src/lib.rs:176-179`），展开后生成实现 `Scene` trait 的构造逻辑，支持组件字段局部覆写、读取 `Resource` 的动态模板 `template(|ctx|)`、嵌套场景 `@scene()`、内联观察者 `on(|ev: On<E>|)` 以及 `Children [ ... ]` 子树写法。调用 `Commands::spawn_scene` 后，实例化任务会排队到位于 `Update` 和 `PostUpdate` 之间的 `SpawnScene` 调度阶段统一执行。从用法上看，它就是 Rust 版的声明式 Prefab（类似于 Unity 的 Prefab / UXML）。

## 8. 调试界面怎么选：Bevy 自研体系与生态的 egui

### 8.1 Bevy 核心自带的调试工具不用外部 GUI

在整个 Bevy 上游仓库里搜索，没有任何 `egui` 或 `Dear ImGui` 依赖。Bevy 核心的调试面板全部建在自家渲染设施上（放在 `bevy_dev_tools` 里），正好用来实战检验 `bevy_ui`：

| 调试工具 | 实现方式 |
|---|---|
| FPS 覆盖层（`fps_overlay.rs`） | 普通 `bevy_ui` 实体（`Node` + `Text` + `GlobalZIndex`），还用到了 `MaterialNode` 自定义材质 |
| picking 调试（`picking_debug.rs`） | 用 `bevy_ui` 的 `Text` 在屏幕上打印指针事件流 |
| 指针可视化（`bevy_picking/cursor.rs`） | 自绘网格指针 |
| UI 布局线框（`bevy_ui_render/debug_overlay.rs`） | `UiDebugOptions` 线框，直接画在 `ui_pass` 里 |
| 渲染图调试（`render_debug`） | 独立管线直接读纹理做可视化 |

### 8.2 社区为什么常用 bevy_egui 做调试面板

第三方库 `bevy_egui` 采用的是经典的“立即模式 GUI + 宿主渲染适配”三步结构：

```text
Update 阶段   从 EguiContexts 取出上下文 → 运行 UI 闭包 → 产出 FullOutput
输入桥        把 WindowEvent 转成 egui RawInput；若 egui 正在占用指针或键盘，就拦截游戏输入
RenderApp     加一个 render graph 节点：拿 epaint 的裁剪三角形列表 → 写顶点/索引缓冲
              → 用专用管线和字体图集画在主画面之上
```

这和裸渲染器接 `Dear ImGui` 的结构基本一致，差别只在接口语言和状态归属。

### 8.3 为什么 Bevy 核心坚持自己做保留模式 UI

很多人会问，既然社区的 `egui` 这么好用，Bevy 官方为什么还要花大力气重写 `bevy_ui`？其实 Bevy 并不是拒绝现成库——底层最难啃的零件它全买了现成的：`taffy` 算布局、`parley + swash` 排字和画字形、`AccessKit` 做无障碍、`winit` 接窗口输入。它唯一不想外包的，是**数据模型归属**。

如果界面不是 ECS 实体，就无法用 `Query` 查、无法做细粒度变更检测、无法进 `bsn!` 场景、无法直接挂动画系统和观察者。因此生态里自然形成了分工：**游戏运行时产品 UI 用 `bevy_ui`，开发期调试工具用 `egui`**——这和 Unity 里“游戏画面用 UI Toolkit、编辑器面板用 IMGUI”的格局如出一辙。客观地说，`bevy_ui` 过去几个版本一直是短板，体验常被 `egui` 压着打，0.20 把它拆成三个 crate 并把文字栈换成 `parley`，正是为了把这块短板补齐。

## 9. 回到 gradients.rs：把全链路串起来看

重新看一眼触发这篇研究的 `examples/ui/styling/gradients.rs`，前面讲的每一层都在里面对上了号：

```rust
commands.spawn(Node { flex_direction: Column, row_gap: px(20), ..default() })
    .with_children(|c| {
        c.spawn((Node { ..default() }, BackgroundGradient::from(LinearGradient { angle, stops })));
    });
commands.spawn_scene(buttons_scene());
```

- **布局**：`Node` 树每帧在 `PostUpdate` 同步给 `taffy`，`px()` 和 `percent()` 只是构造 `Val` 的快捷函数，`aspect_ratio: Some(1.0)` 直接参与正方形约束求解。
- **旋转渐变不触发布局重算**：`update` 系统每帧旋转 `angle`，只改了 `BackgroundGradient` 而没碰 `Node`，所以不会触发 `taffy` 重算，只触发渐变提取系统重新生成色标三角形。这就是组件级变更检测带来的好处：布局和外观互不干扰。
- **按钮切色彩空间**：`bsn!` 里给按钮挂了 `Button` 和悬停观察者，按下后 `Activate` 观察者修改所有 `BackgroundGradient` 的 `InterpolationColorSpace`。因为色彩空间是管线编译变体键，点击瞬间就会切换到对应的着色器管线变体。
- **说明文字联动**：点击按钮改掉 `Text.0` 后，依次触发 `measure_text_system` 重新测宽高 → `ui_layout_system` 重排 → `PostLayout` 重新生成字形 → 渲染层重新提交四边形，整条响应链闭环。

## 10. 与 Unity 界面体系的逐项对照

| 概念 | Bevy 0.20 | Unity |
|---|---|---|
| 保留模式 + Flexbox | `bevy_ui` 实体树 + `taffy` | **UI Toolkit**（UXML / USS + 内置 Flexbox 引擎），整体最接近 |
| 立即模式 | `egui`（第三方） | IMGUI（`OnGUI`） |
| 样式写法 | `Node` 组件字段（Rust 代码或 `bsn!`） | USS 样式表 / UXML |
| 挂载到画面 | 每相机一个 UI 子视图，借主相机颜色附件，在后处理后绘制 | Screen Space Overlay / Camera / World Space |
| 点击命中 | `bevy_picking` 统一管线，UI 只是其中一个后端 | UGUI 用 EventSystem + GraphicRaycaster；UITK 用 PanelEventHandler |
| 事件机制 | 触发事件 + 观察者（支持冒泡、一对多、消息与观察者双通道） | C# 委托回调（`onClick` 一对一注册）或 EventSystem 接口 |
| 控件与主题 | `bevy_ui_widgets` 无样式控件 + `bevy_feathers` 主题 | UITK 控件 + 主题样式表 |
| 状态管理 | 受控组件：控件发 `ValueChange`，由应用改数据 | UITK 类似（绑定 / `SetValue`）；UGUI 常直接修改控件属性 |
| 文字渲染 | `parley + swash` **位图字形图集**（放大会发糊） | TextMeshPro **SDF 图集**（无级缩放更清晰） |
| 圆角与边框 | 片元着色器 SDF，顶点带参数，改圆角零额外贴图开销 | UITK 9-slice 或 UGUI 贴图精灵 |
| 场景描述 | `bsn!` 宏（代码即 Prefab） | Prefab / UXML |
| 层级顺序 | `UiStack` 统一计算排序键 | Sibling Index / Sorting Order |

两者最核心的架构差异在于事件流向：**Unity 习惯“给控件注册回调函数”，Bevy 习惯“往事件系统上挂观察者”**。后者天生方便做一对多监听、向上冒泡拦截（比如弹窗或提示框吞掉点击）和逻辑复用，代价是看代码时数据流不如直接回调直观。

## 11. 对 ash_renderer 的借鉴与现行方案

### 11.1 三条值得借鉴的 UI 渲染设计

1. **独立的叠加 pass，直接借主画面颜色附件且不挂深度附件**：把 UI 叠画在最终画面之上，完全不需要改动主渲染管线（`render_pass.rs:52-63`）。
2. **用顶点自带 SDF 参数画圆角矩形和边框**：一次绘制就能画完带圆角和边框的实心块，省去了九宫格贴图资产和额外采样开销。
3. **CPU 侧做凸多边形裁剪替代动态 scissor**：面对嵌套滚动裁切时，不必频繁切换 GPU 裁剪状态，也不依赖额外硬件特性。

### 11.2 ash_renderer 的实际选择：调试面板用 egui 裸接，运行时 UI 不做

`ash_renderer` 是专注底层 Vulkan 渲染技术的学习工程，没有游戏内产品 UI 需求，但强依赖开发期调试工具。因为我们禁用了 `bevy_render`，依赖官方渲染图的 `bevy_egui` 和 `bevy_ui_render` 都挂不上，所以项目采取了两条互补的调试路线：

- **窗口内实时调试面板用 `egui` 直接对接自研 Vulkan 渲染器**：如今这套集成已经完整落地，并且按分层原则拆得非常干净——CPU 侧逻辑在 `ash_renderer/src/overlay/`（完全不含 `ash::vk` 底层类型），负责把 Bevy 窗口事件转成 `egui::RawInput`、运行 egui pass 并缓存顶点流；GPU 侧资源统一封装在 `ash_renderer/src/render/passes/overlay/` 里的 `OverlayGpu`（管线、动态顶点/索引环、字体和用户贴图图集），最后在后处理完成后叠画到 swapchain 颜色附件上。完整原理与踩坑记录见[《egui 立即模式与裸 GPU 集成》](./egui立即模式与裸GPU集成.md)。
- **进程外自动化查询与控制用 BRP（Bevy Remote Protocol）**：集中在 `ash_renderer/src/remote/`，对外提供 93 个自定义远程方法，既方便脚本压测，也能从外部无界面地读写场景和渲染参数。详见[《bevy_remote：BRP 远程协议与自定义方法》](./bevy_remote%20BRP协议.md)。

## 附：官方示例地图与源码说明

如果想亲自运行 Bevy 0.20 的原生 UI 能力，可以直接从 `examples/ui/` 挑着看：

- 布局 `layout/`：`flex_layout`、`grid`、`z_index`、`fixed_node`、`ghost_nodes`
- 样式 `styling/`：`borders`、`box_shadow`、**`gradients`**（本文切入示例）、`stacked_gradients`
- 滚动 `scroll_and_overflow/`：`scroll`、`scrollbars`、`overflow` 系列
- 文本 `text/`：`text_input`、`ime_support`、`font_*`
- 控件 `widgets/`：`button`、`standard_widgets`、`feathers_*`（主题层）、`tab_navigation`
- 交互 `../picking/`：底层 picking 演示、`ui_drag_and_drop.rs`、`window_fallthrough.rs`

> 源码说明：文中行号基于本仓库 Bevy 0.20.0-dev 快照（2026-10 时点），上游更新后行号可能偏移，查阅时请以符号名为准；未加目录前缀的文件名（如 `lib.rs`、`ui_node.rs`）均指对应 crate 的 `src/` 目录下的文件。
