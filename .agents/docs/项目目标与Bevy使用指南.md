# 项目目标与 Bevy 使用指南

这份文档解决三件事：**说清这个项目到底要练什么**、**讲明白 Bevy 在这里负责什么以及怎么用**、**交代整个文档库该怎么分类和查找**。

当前代码基线是 **Bevy `0.20.0-dev` + `ash` 0.38 + Vulkan 1.3**。全部文档的总入口见 [文档总入口](README.md)，当前进度与分步详情见 [学习目标实现步骤](开发步骤/学习目标实现步骤.md)。

**一句话概括整个项目：用 Bevy 当宿主引擎管窗口、ECS 和资源加载，自己用 Rust 和 ash 写一套 Vulkan Bindless、GPU-driven 的大世界渲染器，不照搬 Bevy 官方渲染器，也不从零造通用引擎。**

## 一、项目目标与边界

这个项目的所有练习重点都在自研渲染器 `ash_renderer` 里，拆成三个核心方向：

1. **Bindless（无绑定索引式取数）**：从一开始就用描述符索引数组按编号直接取网格、矩阵、材质、贴图和光源，不建传统逐对象切绑定的老管线。
2. **GPU-driven（GPU 自己决定画什么）**：把视锥剔除、Hi-Z 遮挡剔除、LOD 选档和间接绘制命令组装尽量搬到 GPU 的计算着色器里，CPU 不再逐个物体拼绘制调用。
3. **大世界数据组织与流送**：让海量对象可以常驻显存、按预算动态加载和淘汰，低保真网格兜底、高精细节按需补齐，支撑大型正式场景实时漫游与现代光照（延迟管线、多光源分簇、级联软阴影、程序化天空、IBL、表面缓存全局光照 SCGI、SSAO、SSR 与完整后处理）。

明确**不做**的事同样重要：

- 不做商业化通用引擎，也不做游戏玩法框架或通用 RenderGraph；
- 不升级或魔改底层 `winit` 窗口库（只在本地 fork 里做过极少数最小化相关的定点修补）；
- 不做 CPU 侧逐物体可见性剔除；
- 不自研通用游戏 UI 框架，调试面板直接用 `egui` 裸接 Vulkan 绘制。

## 二、Bevy 和自研渲染器怎么分工

整个程序只有一个主 World（Bevy 存放全部实体、组件和全局资源的数据库），不启动 Bevy 官方的 `RenderApp` 副世界，也不做跨 World 的 Extract 拷贝。两边的职责划得很清楚：

| 负责方 | 管什么 | 不管什么 |
|---|---|---|
| **Bevy 宿主** | 窗口与事件循环（`winit`）、ECS 实体和组件管理、资产异步加载（glTF/图片）、场景实例化、父子变换传播、输入和远程协议底座 | 禁用了官方整套渲染插件，不会替我们初始化 `wgpu`、上传显存或画画面 |
| **自研 `ash_renderer`** | 监听场景和资产变化、管理 GPU 显存和资源寿命、Bindless 表、GPU 剔除/遮挡/LOD/间接绘制、延迟渲染与全局光照、调试界面和远程控制通道 | 不重写 ECS、窗口系统或资产加载器 |

一帧里数据流经的顺序非常直白：

1. **加载与实例化**：`bevy_gltf` 负责把磁盘上的 glTF 文件读进来，变成 `WorldAsset` 资产，再挂到 `WorldAssetRoot` 实体上展开成场景里的各个实体（带网格、材质和本地变换）。
2. **变换传播与记账（`PostUpdate`）**：Bevy 先把父子层级里的局部变换算出最终的世界矩阵 `GlobalTransform`；紧接着我们的场景账本系统读取变更，把新增、改动或删除的对象记进跨帧账本并标上脏标记。
3. **上传与绘制（`Last`）**：先由流送和上传系统按脏标记把新网格、新贴图（含运行时 BCn 压缩与磁盘缓存）分批送上显存，拿到异步完成票据；再由主帧循环更新帧数据、录制整帧 Vulkan 命令并提交给显卡显示。

我们走的是**“单 World 帧内按序直读 + 增量上传 + GPU 常驻池”**路线。这套取舍适合学习项目，能省掉维护第二套渲染 World 的复杂度；至于大型商业引擎为什么不会把所有内容都搬到 GPU 上驱动，可以看专门的分析：[为什么没有全上 GPU 驱动](笔记/可见性与GPU驱动/为什么没有全上%20GPU%20驱动.md)。

## 三、Bevy 各模块在本项目里怎么用

| Bevy 模块 | 本项目的实际用法 |
|---|---|
| `bevy_app` + `DefaultPlugins` | 组装宿主程序；启动时显式禁用 8 个官方渲染插件，并连带禁用 `UiPlugin` 和 `PbrPlugin`（`PbrPlugin` 依赖 `RenderPlugin` 注册的着色器资产，不连带禁会在启动时报缺失）。 |
| `bevy_ecs` | 场景记账、流送、上传、帧循环全都是挂在主 World 里的普通 system；用 `.before()` / `.after()` 明确先后顺序，不靠注册顺序碰运气。 |
| `bevy_winit` | 保留窗口和系统事件循环；启动时从 `PrimaryWindow` 的 `RawHandleWrapper` 拿到 Win32 窗口句柄，自己创建 `VkSurface`。 |
| `bevy_asset` + `bevy_gltf` | 负责读取 glTF 场景和图片；因为禁了官方渲染插件，项目自己补注册了图片加载器和压缩纹理支持信息，让图片能正常解码加载。 |
| `bevy_transform` | 负责在 `PostUpdate` 把层级关系算出最终的 `GlobalTransform`，供渲染侧直接读取。 |
| `bevy_pbr` / `bevy_render` | 禁用运行时渲染插件，只复用标准材质数据结构（如 `StandardMaterial`）；虽然依赖树里带着 `wgpu`，但自研进程运行时完全不初始化它。 |
| `bevy_animation` | 负责更新骨骼姿态；主线暂不做骨骼蒙皮渲染，真要做时仍需在自研渲染器里补齐关节矩阵上传与顶点蒙皮。 |
| 版本策略 | 不把上游 Bevy 版本彻底写死，但也绝不在日常开发里顺手升级；需要跟进新版本时单独开任务复核本地改动和接口变化。 |

另外，仓库外还有一个个人历史参照项目 `frenderer`（传统绑定式 Vulkan 渲染器，基于 `ash 0.37`），只当设计对照和老管线参考，不往本项目迁移代码，也不接它的 FBX 资产管线——本项目统一只走 glTF。

## 四、给新手的 Bevy 核心概念速览

如果你刚接触 Bevy，记住这八条就足够看懂本项目的宿主代码（想深入原理可以看 [步骤 1 的 Bevy 结构笔记与材料](开发步骤/1-熟悉Bevy结构/README.md)）：

1. **App 和 Plugin（插件）**：`App` 本身几乎不干活，它只是把一堆 `Plugin` 装起来的架子。注意 Vulkan 设备是在 `Startup` 阶段窗口真正创建好之后才初始化的，不在插件 `build` 里建。
2. **ECS 三件套**：实体（Entity）只是一个编号，组件（Component）是挂在编号上的纯数据，系统（System）是声明了“我要读哪些、写哪些数据”的普通函数。
3. **Schedule（调度阶段）**：每帧按固定阶段跑：`First → PreUpdate → RunFixedMainLoop → Update → SpawnScene → PostUpdate → Last`。同一阶段里互相不冲突的系统会自动多线程并行，需要严格先后顺序时必须显式写 `.before()` 或 `.after()`。
4. **变更检测**：`Added<T>` 和 `Changed<T>` 只是按版本号过滤，底层还是会扫一遍符合条件的实体——它能帮你“只上传变化的对象”，不等于“完全不用遍历”。另外，`RemovedComponents<T>` 只告诉你哪个实体删了组件，拿不到被删之前的旧值。
5. **资产系统**：网格和贴图的真实数据存在 `Assets<T>` 里，实体上只挂一个句柄 `Handle<T>`。强句柄负责保活，加载过程是异步的，所以刚发起加载时查不到数据（`None`）完全正常，不是报错。
6. **父子层级**：父子关系靠 `ChildOf` / `Children` 自动维护，删除父实体会递归删掉整棵子树；每帧变换传播完之后，直接读 `GlobalTransform` 就能拿到世界空间矩阵。
7. **Message 与 Observer**：`Message` 是放进队列里、让系统在下一帧或本帧按批读的缓冲消息；`Event` + `Observer` 是触发瞬间就立刻回调的机制。两者各有用途，在 Bevy 里同时存在。
8. **WorldAsset 的三层意思**：glTF 文件里的场景节点只是磁盘数据，`WorldAsset` 是读进内存、可反复实例化的模板，真正运行起来的实体都住在引擎的 `World` 里。

## 五、渲染侧从 Bevy 里拿哪些数据

| 渲染需要的数据 | 在 Bevy 里从哪拿 |
|---|---|
| 相机 | 实体上的 `Camera`、`Projection` 和 `GlobalTransform` |
| 网格 | `Mesh3d(Handle<Mesh>)` → 查 `Assets<Mesh>` 拿顶点位置、法线、切线、UV 和索引 |
| 材质 | `MeshMaterial3d<StandardMaterial>` → 查 `Assets<StandardMaterial>` 拿基础色、金属度/粗糙度、透明度模式与贴图句柄 |
| 贴图 | 材质里的 `Handle<Image>` → 查 `Assets<Image>` 拿像素字节、格式和采样设置，再自己创建 `VkImage` |
| 世界矩阵与层级 | 变换传播后的 `GlobalTransform`，以及 `ChildOf` / `Children` |
| 灯光 | `DirectionalLight`、`PointLight`、`SpotLight`，以及全局环境光资源 |
| 场景实例化 | `bevy_gltf` 产出 `WorldAsset`，通过 `WorldAssetRoot` 展开成场景实体 |

## 六、值得跑一遍的官方 Bevy 示例

在仓库根 `F:\okzkx\bevy` 下可以直接运行这些官方示例，用来对照学习 Bevy 的用法：

```bash
cargo run --example hello_world           # 最小的 App 骨架
cargo run --example 3d_scene              # 最基本的 3D 网格、材质、灯光与相机
cargo run --example parenting             # 父子层级与变换传播
cargo run --example load_gltf             # 加载 glTF 场景
cargo run --example query_gltf_primitives # 遍历 glTF 展开后的网格与材质实体
cargo run --example change_detection      # 观察 Added / Changed 变更检测行为
cargo run --example observers             # 观察 Observer 立即回调机制
cargo run --example bsn                   # 了解 BSN 场景语法
cargo run -p bevy_city --release -- --no_cpu_culling --size 50  # 观察大世界场景组织方式
```

如果要对照 Bevy 官方渲染器的内部思路（只读参考，不照抄），可以重点看：

- 宿主与跨 World 提取对照：`examples/app/empty_defaults.rs`、`examples/app/custom_loop.rs`、`examples/app/headless_renderer.rs`
- 大世界场景组织：`examples/large_scenes/bevy_city`、`examples/large_scenes/bistro`
- 官方 GPU-driven 思路：`crates/bevy_pbr/src/render/` 下的预处理与间接参数相关模块，以及 `examples/3d/occlusion_culling.rs`、`examples/3d/visibility_range.rs`

## 七、容易踩的几个坑

- **资产异步到货是常态**：CPU 拿到句柄、数据上传到显存、描述符槽可以安全采样，这是三个先后发生的阶段，绝对不能混为一谈。空帧或暂时缺席时要优雅跳过。
- **别把 `Changed<T>` 当成免费事件队列**：只读逻辑不要随手借用 `&mut` 解引用，否则会白白触发脏标记；资产本身内容修改要另看 `AssetEvent`。
- **查支持不等于已启用**：Vulkan 的版本、驱动支持的特性、创建设备时实际启用的特性、运行期合法的用法，必须分开核对；任何改动都要开着 Vulkan 验证层实测，不能只看“没崩”。
- **跟进上游前先查 fork 改动**：浅克隆仓库如果要查深历史可能需要补拉历史；升级 Bevy 版本前必须单独建分支并核对本地改动。

## 八、文档库怎么分类与归档

整个 `.agents/docs/` 按用途分成清晰固定的几块，新写文档先对号入座，写完后顺手在对应目录的 `README.md` 登记入口，不往根目录乱塞文件：

```text
.agents/docs/
├── README.md                       ← 全库总入口（导航页）
├── 项目目标与Bevy使用指南.md       ← 本篇：项目目标、Bevy 用法与归档规矩
├── 阅读路线/                       ← 从零读懂 ash_renderer 源码的六段路线与深读篇
├── 笔记/                           ← 跨步骤沉淀的机制笔记（按 11 个主题目录分类）
│   ├── README.md                   ← 笔记总面板
│   ├── 命令与提交/  同步与队列/  显存与资源/  资源更新与流送/
│   ├── 可见性与GPU驱动/  管线与计算/  光照与材质/  SCGI/
│   ├── 宿主与场景/  工程方法/  参考索引/
├── 开发步骤/                       ← 全部开发历程（步骤 1～20）与需求登记处
│   ├── 学习目标实现步骤.md         ← 全局路线图（唯一状态总表）
│   ├── 学习目标执行记录归档.md     ← 历史执行记录与数据归档
│   ├── 待修复清单/                 ← 缺陷登记处（README + 正本 + 按项记录）
│   ├── 外置拓展需求/               ← 编号外拓展需求登记处（README + 正本）
│   └── 1-熟悉Bevy结构/ … 20-水面/
│       ├── README.md               ← 步骤级大白话入口（计划 / 结果 / 施工顺序 / 详细材料）
│       ├── 施工计划：*.md          ← 步骤级总纲计划（如有）
│       ├── 材料/                   ← 步骤级知识点与调研材料（如有）
│       └── N.M-段名/               ← 各施工段目录（段 README + 施工计划 + 施工记录 + 流程导读）
├── 场景管理/                       ← 测试场景专用档案库（agy-scenes/v1，含现役/备选/规划场景与机位预设）
├── 错误处理/                       ← 两层错误处理体系与统一错误通道专题
└── 审查与复盘/                     ← 历史全仓缺陷审查、质量复盘与文档代码对账报告
```

几条日常维护规矩：

- **步骤编号唯一且只增不复用**：`N` 是步骤（如步骤 13），`N.M` 是段（如 `13.1`），`N.M.K` 是具体任务（如 `13.1.1`）。
- **目录 README 一律写大白话**：步骤和段的 `README.md` 只讲清“计划做什么、做成什么样、顺序和详细材料链接”，不堆砌代码符号和审计明细（细则见 [步骤 README 规范](../rules/步骤README规范.md)）。
- **笔记与材料一律给人看懂**：遵循 [写文档纪律](笔记/工程方法/写文档纪律.md)，用直白日常语言讲清机制，术语首现带白话解释，不用花哨比喻，不把结论重复说三遍。
- **两个登记处只登记不承施工责任**：具体维护方式见 [登记处与记录文件夹规范](../rules/登记处与记录文件夹规范.md)。

## 相关入口

- 全部文档导航：[文档总入口](README.md)
- 代码怎么读：[阅读路线](阅读路线/README.md)
- 按机制查原理：[笔记面板](笔记/README.md)
- 开发进度与各步记录：[学习目标实现步骤](开发步骤/学习目标实现步骤.md) ｜ [待修复清单](开发步骤/待修复清单/README.md) ｜ [外置拓展需求](开发步骤/外置拓展需求/README.md)
- 跨步骤专题与历史审查：[错误处理](错误处理/README.md) ｜ [审查与复盘](审查与复盘/README.md)

注：建档前的早期选型论证保存在个人上游知识库（`C:\Users\zengkaixiang\.agents\docs\游戏制作\游戏引擎\渲染\渲染管线\` 下的《Bevy 大世界渲染选型与自研渲染器决策》《自研渲染器宿主引擎选型：Unity、Godot 与 Bevy》《技术美术\Bindless 与 GPU 驱动渲染参考》）。
