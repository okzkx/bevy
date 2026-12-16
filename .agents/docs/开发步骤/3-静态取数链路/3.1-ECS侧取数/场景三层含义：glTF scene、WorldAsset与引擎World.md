# 场景三层含义：glTF scene、WorldAsset 与引擎 World

在写代码和看文档时，“场景（scene）”这个词很容易让人糊涂：glTF 文件里有个 `scenes`，Bevy 老教程里有个 `SceneRoot`，平时聊引擎时又常说“往场景里放相机和模型”。**在本项目里提到“场景”时，必须先分清它属于哪一层：glTF 文件里的 `scenes[]` 只是资产自带的组装说明，`WorldAsset` 是它存成 Bevy 资产后的形态，而真正承载游戏里所有运行对象的容器是引擎 `World`。** 步骤 3.1.2 做的“场景进场”，本质上是一次**资产实例化**，被填满的容器是引擎 `World`。

## 一、四层概念一次分清

把平时容易混在一起的四个说法摊开对照，再对应到 Unity 里的常见概念，就很好理解了：

| 层次 | 存在于哪里 | 到底是什么 | Unity 里的对应概念 |
|---|---|---|---|
| glTF `scenes[]` | 模型资产文件内部 | 建模软件（如 Blender）导出时附带的节点组织：有哪些根节点、怎么按层级和变换组装起来 | Prefab 资产**内部**的根层级结构 |
| `WorldAsset`（子资产 `…#Scene0`） | Bevy 资产系统 | 把上面那棵实体树序列化之后形成的资产形态（相当于实体树存档） | Prefab 资产本体 |
| **引擎场景（`World`）** | 程序运行时 | **全量运行时数据库**：包含所有实体和所有资源（连窗口、时间、Vulkan 设备这些非渲染对象都在里面） | Unity 整个运行时状态（所有已加载 Scene 加全局管理器） |
| 场景内容（渲染器语境） | `World` 的一个子集 | **一帧里会被渲染的实体集合**：模型实例（`Mesh3d`、`MeshMaterial3d`、`GlobalTransform`）加上相机和灯光，靠组件查询划出来 | Unity 里当前要参与渲染的 GameObject 集合 |

## 二、为什么 glTF 文件里也会出现 “scene”

用 Blender 等建模软件导出模型时，物体的父子层级和摆放位置会跟着文件一起导出。glTF 规范把这套层级清单命名为 `scenes[]`，所以它**不是引擎里的运行时场景，而是这份模型文件自带的“推荐组装说明书”**。

以 FlightHelmet 头盔为例，它的文件里只有 1 个 `scene`，下面挂着 6 个根节点；复杂的 glTF 文件也可以包含多个 `scenes[]`，提供多套不同的组装方式。因此写 `load("…#Scene0")` 并不是在加载整个游戏世界，而是按模型自带的第 0 号组装方案进行实例化。`GltfAssetLabel::Scene` 里的 `Scene` 字样，纯粹是直译 glTF JSON 里的字段名。

## 三、Bevy 0.20 的新命名：`WorldAsset` 替代了旧的 `Scene`

在 Bevy `0.20.0-dev` 中，序列化后的实体树资产叫 `WorldAsset`，用来把它实例化进世界的组件叫 `WorldAssetRoot`。

这个类型以前叫 `SceneRoot`。Bevy 官方源码注释明确解释了改名原因：引擎把 “scene” 这个词让给了新一代场景书写语法系统 `bevy_scene`（也就是 `bsn!` 宏和 `ScenePatch`，详见《[BSN 场景语法与 Unity 场景对比](../../1-熟悉Bevy结构/材料/BSN场景语法与Unity场景对比.md)》），同时把资产侧改名为 `WorldAsset` 来消除歧义。

因此，读旧版 Bevy 教程时可以按下面这组映射来换算：

- 旧 `Scene` → 现在叫 `WorldAsset`
- 旧 `SceneRoot` → 现在叫 `WorldAssetRoot`
- 旧 `DynamicScene` → 现在叫 `DynamicWorld`

当你 `spawn` 一个带 `WorldAssetRoot` 的实体时，Bevy 会自动给它补上 `WorldInstance`、`Transform` 和 `Visibility` 组件。它就是一个普通实体，作用类似 Unity 里 `Instantiate` 出来的 Prefab 根节点，资产加载完成后，整棵子节点树就会挂到它下面。

## 四、本项目里的职责分界

分清这几层之后，引擎操作和资产加载的边界就很直观了：

- **加载模型 = 资产实例化**：3.1.2 请求加载 FlightHelmet 并生成 `WorldAssetRoot`，加载器自动把节点变换、`ChildOf` / `Children` 父子关系和带网格、材质的子实体展开进 ECS，放进引擎 `World`。
- **相机和灯光属于引擎层元素**：FlightHelmet 文件里没有任何相机和灯光，所以 3.1.3 需要我们在引擎层手动 `spawn`。步骤 3.5 收官时的完整运行时场景，就是“头盔实例树 + 相机 + 灯光”的合集。
- **往场景里摆东西靠 `spawn` + `Transform`**：加载文件只是拿资产，把资产放进世界摆好位置永远是 `spawn` 实体的动作。

## 五、全项目用词速查表

一句话口诀：**在文件里的都是资产，进到 `World` 里的都是实体。** 日常写文档和沟通统一按下面标准称呼：

| 想表达什么 | 推荐用词 | 避免使用 |
|---|---|---|
| 序列化实体树资产 | **`WorldAsset` / `WorldAssetRoot`** | “Scene 资产”“场景资产”“场景子资产” |
| glTF 文件里的节点组装清单 | glTF `scenes[]` 字段 / `#Scene0` 标签 | 含糊地称为“glTF 场景” |
| 运行时大容器 | **引擎场景 / `World`** | — |

有两个地方的 `Scene` 字样改不掉也没必要改：枚举 `GltfAssetLabel::Scene(0)` 和路径标签 `#Scene0`。它们对应 glTF JSON 的原始字段名，是资产寻址键的一部分，Bevy 官方自己也保留了它们，读代码时当成定位标签看就行。

同样，本项目源码里的 `scene/` 模块以及 `SceneEntryPlugin`、`report_scene_arrival`、`report_scene_collected`（以及早期 3.1 的 `collect_scene`，从 4.1 起演进为维护 `InstanceLedger` 的 `update_ledger`）也不需要改名。这里的 `scene` 取的是前面表格里的第四层含义——**渲染器眼里“这一帧要画的场景内容”**（也就是通过组件查询挑出来的模型、相机和灯光），它不管窗口、输入和 Vulkan 设备，并不是整个 `World`，叫 `world/` 反而名不副实。

## 六、三个记忆要点

- glTF 里的 `scenes[]` 是模型文件自带的组装说明书，不是游戏运行时场景。
- `WorldAsset` 是它的 Bevy 资产形态（旧名 `Scene` / `SceneRoot`），生成 `WorldAssetRoot` 相当于把 Prefab 实例化出来。
- `World` 是包含一切运行状态的全量数据库，“场景内容”是其中参与渲染的子集（模型实例 + 相机 + 灯光）；本项目里的 `scene/` 模块指的就是这一子集。
