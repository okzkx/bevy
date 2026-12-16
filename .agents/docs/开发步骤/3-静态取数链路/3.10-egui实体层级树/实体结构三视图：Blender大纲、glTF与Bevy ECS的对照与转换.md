# 实体结构三视图：Blender 大纲、glTF 与 Bevy ECS 的对照与转换

做完步骤 3.10 的 `egui` 实体层级树窗口后，把 FlightHelmet 模型（`assets/models/FlightHelmet/FlightHelmet.gltf`，由 Maya 2018 的 babylon.js 导出器生成并经过少量手工调整）同时在 Blender 和我们的程序里打开，会发现两边的树长得不太一样。这篇文档把同一份资产在 Blender 大纲、glTF 磁盘文件和 Bevy ECS 主世界里的结构并排对齐，并把 `glTF → Blender` 与 `glTF → Bevy ECS` 两条转换链条拆清楚。

**Blender 大纲、glTF 文件和 Bevy ECS 并不是同一棵树的三种画法，而是三种完全不同的组织视图：glTF 是用平行数组加数字索引互相引用的扁平仓库；Blender 导入时把它还原成了“对象拥有数据和材质槽”的从属视图；而 Bevy 加载后把它展开成了“场景层级节点加叶子绘制单元”的 ECS 实体树。**

## 1. 同一份 FlightHelmet 在三个地方实际长什么样

### 1.1 Blender 大纲（Blender 5.2 导入视图）

```text
Scene Collection
├─ GlassPlastic_low        ← Object（场景对象）
├─ Hose_low                ← Object
│  └─ Hose_low             ← 网格数据块（Mesh Data，不是子对象）
│     └─ HoseMat           ← 材质槽（Material Slot，更不是子对象）
├─ LeatherParts_low
├─ Lenses_low
├─ Light                   ← Blender 新建场景自带的默认灯光，与文件无关
├─ MetalParts_low          → MetalParts_low ▸ MetalPartsMat
└─ RubberWood_low          → RubberWood_low ▸ RubberWoodMat
```

在 Blender 里，六个部件平铺在 `Scene Collection` 下面，因为原始文件里它们本来就是平级的兄弟节点。这里最容易看混的一点是：**Blender 大纲里的缩进有两种完全不同的含义**——Object 和 Object 之间的父子缩进才是场景层级（对应 glTF 的 node 树），而 Object 下面展开的网格数据块和材质槽只是“数据归属关系”，它们并不是场景里的子对象。

### 1.2 glTF JSON（磁盘上的原始文件）

打开 `FlightHelmet.gltf` 看原始数据结构：

```text
asset.generator = "babylon.js glTF exporter for Maya 2018 v20200228.3 (with minor hand modifications)"
scenes[0]       ：没有 name，包含 nodes = [0, 1, 2, 3, 4, 5]
nodes[0..5]     ：只有 { name, mesh: i } 两个字段——无位移/旋转/缩放/矩阵，无 children
meshes[0..5]    ：每个 mesh 恰好有 1 个 primitive，第 i 个引用 materials[i]
materials[0..5] ：HoseMat / RubberWoodMat / GlassPlasticMat / MetalPartsMat / LeatherPartsMat / LensesMat
cameras         ：无；extensionsUsed：无（未启用灯光扩展，文件里没有灯也没有相机）
textures/images ：15 张 PNG = 5 个材质 × 3（BaseColor / Normal / OcclusionRoughMetal 三合一贴图）
```

**在 glTF 里，唯一构成树形层级的只有 `nodes` 数组**（这份文件深度为 1，没有嵌套子节点）。网格、材质、贴图全部都是与节点平行的扁平数组，彼此只靠数组下标互相引用。另外，因为 `OcclusionRoughMetal` 三合一打包贴图同时被环境遮蔽（occlusion）和金属粗糙度（metallicRoughness）两个材质槽共用，这就是步骤 3.1 采集统计里“24 个贴图槽去重后剩 15 张贴图”的原因。

### 1.3 Bevy ECS（`0.20.0-dev` 运行时主 World）

```text
相机 #349 / 方向光 #350       ← 步骤 3.1.3 由项目代码自己创建（文件里没有）
WorldAssetRoot #351          ← 挂载入口：只持有一个 Handle，等场景资产加载完毕
└─ Scene0 #369               ← glTF 的 scenes[0] 变成实体（原场景无名，兜底叫 "Scene0"）
   ├─ Hose_low #370                  ← node 实体：挂 Transform + Visibility + Name
   │  └─ Hose_low.HoseMat #376       ← primitive 实体：挂 Mesh3d + MeshMaterial3d + Aabb
   ├─ RubberWood_low #371            → RubberWood_low.RubberWoodMat #377
   ├─ GlassPlastic_low #372          → #378
   ├─ MetalParts_low #373            → #379
   ├─ LeatherParts_low #374          → #380
   └─ Lenses_low #375                → #381
```

在 Bevy 里，**网格、材质和贴图都不是实体**，它们的数据本体统一存放在 `Assets<Mesh>`、`Assets<StandardMaterial>` 和 `Assets<Image>` 这几个资产容器里。像 `#376` 这样的 primitive 叶子实体，只是同时挂上了 `Mesh3d`（网格句柄）和 `MeshMaterial3d<StandardMaterial>`（材质句柄），代表“一次绘制调用所需的全部输入”。它的名字 `"{mesh 名}.{材质名}"` 来自 `bevy_gltf` 的 `primitive_name`（`bevy_gltf/src/loader/gltf_ext/mesh.rs:10`）；因为这份文件里 mesh 和 node 同名，看起来就像“节点名.材质名”。我们 3.10 树窗口里显示的 `[mesh]`、`[mat]` 标签，就是直接检查该实体身上有没有挂这两个组件。

## 2. 转换链一：glTF → Blender（导入器把索引还原成从属视图）

Blender 导入 glTF 时，把原本扁平的数组和数字索引重新拼回了美术习惯的“对象拥有数据”层级：

| glTF 里的原始数据 | 导入 Blender 后的对应位置 |
|---|---|
| `nodes` 树 | Object 的父子层级（节点的平移/旋转/缩放转为 Object 变换；本文件全平铺，所以都是兄弟） |
| `node.mesh` 下标指向 `meshes[i]` | Object 关联的 Mesh Data（网格数据块） |
| `primitive.material` 下标指向 `materials[i]` | Object 或网格上的材质槽（每个 primitive 的材质占一个槽） |
| `textures` / `images` | 材质节点图里的 Image Texture 节点 |
| `node.camera` / `KHR_lights_punctual` | Camera 或 Light 类型的 Object（本文件里两者都没有） |

所以 Blender 大纲里看到的“Object → 网格数据块 → 材质槽”三层展开，其实是导入器为了方便编辑重建出来的**所有物视图**，并不是 glTF 文件磁盘上的嵌套结构。

## 3. 转换链二：glTF → Bevy ECS（分两段进主世界）

Bevy 加载 glTF 并展开到运行时主 World 分成清晰的两段。

### 3.1 第一段：后台加载期，先在临时草稿 World 里拼好整棵树

`bevy_gltf` 加载器在后台线程里按以下顺序组装（源码位于 `crates/bevy_gltf/src/loader/mod.rs`）：

- 为每个 glTF scene 创建一个全新的临时草稿 `World::default()`（约 1049 行）。
- 创建场景根实体，挂上 `Transform`、`Visibility` 和 `Name`；如果 scene 没有名字，自动按序号兜底命名为 `"Scene0"`（约 1056~1066 行）。
- 递归调用 `load_node`：为每个节点生成带 `Transform`、`Visibility`、`Name` 的 node 实体（约 1560~1563 行）。注意相机和灯光的落点不同——如果节点带相机，`Camera3d` 和 `Projection` 组件**直接挂在 node 实体身上**（约 1623 行）；如果节点带灯光，则会**额外创建一个子实体**挂上 `DirectionalLight` 等组件（约 1781 行）。
- 遍历节点引用的网格里的每个 primitive，在 node 下新建一个叶子子实体，挂上 `Mesh3d`、`Aabb`（约 1690~1695 行）以及 `"{mesh 名}.{材质名}"` 名称（约 1754 行）。
- 挂载材质句柄：官方负责这步的 `GltfExtensionHandlerPbr` 是包内私有（`pub(crate)`）且跟着 `PbrPlugin` 一起被我们禁用了，因此本项目由自写的 `AshMaterialHook::on_spawn_mesh_and_material`（位于 `ash_renderer/src/scene/mechanism/host/material_hook.rs:79`）按标签取出材质句柄并补插 `MeshMaterial3d`。
- 最后用 `WorldAsset::new(world)` 把整棵草稿树打包成一个场景资产，以 `"Scene0"` 子资产标签挂到 glTF 资产下（约 1149 行）。

### 3.2 第二段：运行期进场，通过反射展开进主 World

- 我们的业务代码在 `Startup` 里只写了两行：用 `asset_server.load("...#Scene0")` 请求加载，并生成一个带 `WorldAssetRoot` 组件的空实体（见 `ash_renderer/src/scene/content/world_asset.rs:46-47`）。如果资产还没加载完，spawner 队列会每帧等待。
- 一旦场景资产到货，`world_instance_spawner_system`（位于 `crates/bevy_world_serialization/src/world_asset_spawner.rs:565`）会借助 `AppTypeRegistry`（类型反射注册表）把草稿世界里的全部组件**反射拷贝**到主世界的新实体上，用 `EntityHashMap` 重映射所有实体引用（包括父子关系和蒙皮关节），最后把草稿树的根节点挂到 `WorldAssetRoot` 名下。任何没注册反射的类型在这一步都会直接 panic（约 635 行）——这就是 `AshMaterialHook` 必须手动补调 `register_asset_reflect` 的原因。

### 3.3 glTF 概念到 Bevy ECS 的落点速查

| glTF 概念 | Bevy 里的落点 | 是不是 ECS 实体 |
|---|---|---|
| `scenes[i]` | 场景根实体（如 `Scene0`，挂在 `WorldAssetRoot` 下） | 是 |
| `nodes[i]` | node 实体（`Transform` + `Name`，纯层级节点） | 是 |
| `meshes[i]` | `Assets<Mesh>` 容器里的一条资产 | 否 |
| `primitive` | node 的叶子子实体（`Mesh3d` + `MeshMaterial3d` + `Aabb`） | 是 |
| `materials[i]` | `Assets<StandardMaterial>` 容器里的一条资产 | 否 |
| `textures` / `images` | `Assets<Image>` 容器里的一条资产 | 否 |
| `node.camera` | 直接合挂在 node 实体上的相机组件 | 是（与 node 合并） |
| `KHR_lights_punctual` 灯光 | 挂在 node 之下的独立子实体 | 是（多一层子节点） |

## 4. 三视图总对照表

| 概念 | Blender 大纲 | glTF JSON | Bevy ECS |
|---|---|---|---|
| 场景 | Scene / View Layer | `scenes[]` | `Scene0` 实体（位于 `WorldAssetRoot` 之下） |
| 层级节点 | Object（父子层级） | `nodes[]`（唯一的一棵树） | node 实体（`Transform` + `Name`） |
| 网格数据 | Object Data（从属缩进） | `meshes[]`（索引引用） | `Assets<Mesh>` 资产条目（非实体） |
| 材质数据 | 材质槽（从属缩进） | `materials[]`（索引引用） | `Assets<StandardMaterial>` 资产条目（非实体） |
| 最小绘制单元 | 无单独实体概念 | `primitive`（mesh 内的子项） | primitive 叶子子实体 |
| 贴图 | 材质节点图里的 Image Texture | `textures[]` / `images[]` | `Assets<Image>` 资产条目（非实体） |
| 相机 / 灯光 | Camera / Light 类型 Object | node 附加字段 / KHR 扩展 | 相机组件合在 node 上；灯光是 node 子实体 |

## 5. 最容易看混的五个细节

1. **分清 Blender 大纲里的两种缩进**：Object 之间的父子缩进对应 glTF 的 node 树；Object 下面展开的网格数据块和材质槽只是数据引用，绝不是子对象。
2. **三个视图里都不存在“网格实体”或“材质实体”**：在 Blender 里它们是数据块和槽位，在 glTF 里是平行数组条目，在 Bevy 里是 `Assets<T>` 容器条目。真正构成场景层级树的，始终只有节点（以及 Bevy 拆分出的 primitive 叶子）。
3. **Bevy 的 `AssetId` 序号不一定等于 glTF 的数组下标**：因为 `AshMaterialHook::on_root` 会提前往 `Assets<StandardMaterial>` 塞一个默认兜底材质占掉 0 号，导致模型里的材质序号整体往后顺延一位（比如 `RubberWoodMat` 在 glTF 里是 `materials[1]`，到了 Bevy 里 `AssetId` 却是 2）；而 `Assets<Mesh>` 没有兜底项，所以序号恰好一致。
4. **实体编号只反映分配顺序，不反映层级和数量**：6 个 node 排成 `#370~375`、6 个 primitive 排成 `#376~381`，是因为草稿世界按批次展开留下的序号印记；`#351` 和 `#369` 之间空了一截，则是加载期间引擎别处创建的临时实体占过号。
5. **排查差异时拿 glTF 当共同基准**：这份资产源自 Maya，Blender 和 Bevy 都只是各自视角下的解读视图。遇到“两边树形对不上”，直接打开 glTF 文件核对 `nodes` 与索引，不要把某一个软件的大纲当成标准答案。

## 6. 这些结构怎样接入本项目的各个模块

- **步骤 3.10 实体层级树窗口**：按 `Children` / `ChildOf` 关系只读展示主 World 的实体树，根据组件存在性标出 `[mesh]` 和 `[mat]`；用户点选后写入 `SelectedEntity`，喂给步骤 3.11 的属性编辑面板。
- **场景采集链路**：渲染器的实例账本 `InstanceLedger`（步骤 4.1 由早期的 `CollectedScene` 快照演进而来）按每个可绘制实体记一行，采集的正是带完整父级变换链的 primitive 叶子实体——它是渲染器消费的最小单位。
- **步骤 3.11 / 3.12 的编辑入口**：无论是属性面板手动拖拽，还是 BRP 命令行远程修改，改动的都是 node 或 primitive 实体上的 `Transform` 组件，两边复用同一套修改函数。
- **句柄解耦设计**：实体树只管层级和句柄（`Handle` / `AssetId`），网格与贴图实体数据都在资产容器里；上传链路只认 `AssetId`，和场景树结构彻底解耦。
