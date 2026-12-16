# glTF 加载链路：从磁盘到 Mesh3d

把磁盘上的 `.gltf` 或 `.glb` 模型文件加载进 Bevy，最后变成主世界里带着 `Mesh3d`（3D 网格引用组件）和 `GlobalTransform`（世界空间变换矩阵）的实体，中间到底经历了哪些步骤？它和直接把模型塞进 GPU 的传统渲染器（比如 `frenderer`）以及 Unity 相比，架构差异又在哪里？这篇文章按时间顺序一站一站走完。

**核心判断：Bevy 和 `frenderer` 底层用的是同一个 `gltf` 解析库，真正的分水岭在于解析完的数据放哪——`frenderer` 直接往 GPU 显存里塞，而 Bevy 先把模型拆成与渲染器无关的中央资产（`Assets<Mesh>`、`GltfMaterial`、`WorldAsset`），再让渲染器按需读取和上传。**

## 全链路总览：从磁盘文件到可读取的 `Mesh3d`

```text
asset_server.load("model.gltf#Scene0")         ← 立刻返回占位 Handle，磁盘读取在后台异步进行
   │
   ├─ 后台异步任务：GltfLoader::load_gltf
   │    ├─ 用 gltf crate 解析 JSON；load_buffers 读取 .bin 和贴图字节
   │    ├─ 逐网格、逐图元（primitive）构造 bevy_mesh::Mesh
   │    │     └─ add_labeled_asset("Mesh0.Primitive0", mesh)   把子资产放进资产仓库
   │    ├─ 逐材质构造 GltfMaterial（渲染无关的纯数据结构）
   │    │     └─ 若启用了扩展处理器（如 PBR 扩展），顺手转成 StandardMaterial 资产
   │    └─ 在临时 World 里按 glTF 节点树逐个生成实体
   │          └─ 打包为 WorldAsset::new(world) 场景资产
   │
   ├─ 可选的渲染语义注入：例如 GltfExtensionHandlerPbr 给网格实体补上 MeshMaterial3d
   │
   ├─ 用户 spawn(WorldAssetRoot(handle)) → 组件 Add 钩子把整棵实体树展开进主 World
   │     └─ 网格实体自带 (Mesh3d(Handle<Mesh>), Transform, GlobalTransform, Aabb, …)
   │
   └─ 渲染系统 Query<(&Mesh3d, &GlobalTransform)> → 查 Assets<Mesh> 读顶点数据
```

下面把这条链路拆成五个站点逐一细看。

## 第 0 站：`GltfPlugin` 注册资产类型与加载器

`GltfPlugin::build`（位于 `crates/bevy_gltf/src/lib.rs`）启动时主要做两件事：

- 调用 `init_asset` 注册 6 种资产类型：`Gltf`（顶层目录容器）、`GltfNode`、`GltfMesh`、`GltfPrimitive`、`GltfSkin`、`GltfMaterial`。
- 调用 `preregister_asset_loader::<GltfLoader>(&["gltf", "glb"])`，把 `.gltf` 和 `.glb` 扩展名绑定给 `GltfLoader`。

此外，Bevy 0.19 还引入了一个名为 `GltfExtensionHandlers` 的全局资源，用来存放一组扩展处理器钩子。渲染模块（如 `bevy_pbr`）可以把自己的处理器注册进去，在模型加载时顺便把中立数据转成渲染器需要的材质和组件。

## 第 1 站：用 `AssetServer` 和 `#label` 发起异步请求

加载 glTF 里的某一个子资产时，常见写法是：

```rust
let scene_handle = asset_server.load(GltfAssetLabel::Scene(0).from_asset("model.gltf"));
// 等价的字符串简写：
let scene_handle = asset_server.load("model.gltf#Scene0");
```

这里有三个关键机制：

- **`#label` 是子资产寻址键**：`GltfAssetLabel` 枚举覆盖了 `Scene`、`Node`、`Mesh`、`Primitive { mesh, primitive }`、`Material`、`Animation` 等。整条 `"路径#label"` 字符串全局唯一，指向单个文件拆出来的某份子资产。
- **调用即返回占位句柄**：`load` 不会阻塞主线程，而是立刻返回一个可用的 `Handle`（句柄，指向资产的轻量引用凭证），文件读取和解析留在后台线程池里完成。
- **自动去重**：多个地方反复请求相同的 `"路径#label"` 时，`AssetServer` 会直接返回指向同一份资产的 `Handle`，不会在内存里重复加载两遍。

## 第 2 站：后台异步解析（`load_gltf`）

后台任务跑到 `GltfLoader::load_gltf` 后，会把文件拆成网格、材质、场景树三块数据。

### 网格（`Mesh`）转换：按语义分列、按需补全

遍历文件里的每个网格（mesh）和下面的每个图元（primitive，指单一材质对应的一段几何体）时，加载器会执行以下操作：

- **创建时就声明数据用途**：调用 `Mesh::new(topology, settings.load_meshes)`，第二个参数是 `RenderAssetUsages`（用来声明这份网格数据要留在 CPU 主世界还是搬去 GPU 渲染世界，后文详述）。
- **顶点属性按语义分列存放**：调用 `mesh.insert_attribute(attribute, values)`，把位置（`POSITION`）、法线（`NORMAL`）、纹理坐标（`UV`）各自存成独立数组，而不是硬凑成固定交错格式。
- **索引与变形目标**：调用 `insert_indices` 写入索引，遇到 `u8` 索引会自动升格为 `u16`；变形目标（morph targets）则搬进 `PrimitiveMorphAttributes`。
- **缺什么才补什么**：如果原始模型没有法线，才拆开顶点并用 `compute_flat_normals` 补算平面法线；只有当材质需要切线（例如用了法线贴图）且模型没带切线时，才跑 `mikktspace` 生成切线。相比之下，`frenderer` 是不管需不需要，一律强制跑 `mikktspace`。
- **注册为独立子资产**：调用 `add_labeled_asset("Mesh0.Primitive0", mesh)` 入库。注意粒度：**一个 glTF 图元对应一份独立的 `Mesh` 资产**。

### 材质（`Material`）：彻底渲染无关的 `GltfMaterial`

Bevy 0.19 把数据模块和渲染模块彻底拆开，**`bevy_gltf` 里已经完全不出现 `StandardMaterial`**。`load_material` 解析出来的是一种渲染无关的纯数据结构 `GltfMaterial`，里面只存基础色、金属度、粗糙度和各张贴图的 `Handle`。至于怎么把它变成某种渲染管线专用的材质，则交给下一站的扩展处理器。

### 场景树与 `WorldAsset`（世界资产）

接着，加载器会新建一个临时 `World`，按 glTF 的节点层级往里生成实体：节点之间用 `ChildOf` / `Children` 建好父子关系并挂上局部 `Transform`；节点下面的每个图元再挂一个子实体，核心代码如下：

```rust
let mut mesh_entity = parent.spawn((
    Mesh3d(load_context.get_label_handle(primitive_label.to_string())),
    mesh_entity_transform,
));
```

这里用 `get_label_handle` 而不是直接塞裸句柄，有一个很重要的作用：**为场景资产和子网格资产建立依赖边**。只要底下的某个 `Mesh` 子资产还没加载完，整个场景就不会触发 `AssetEvent::LoadedWithDependencies`，避免半成品被提前渲染。

随后加载器会按内容补齐包围盒 `Aabb`（直接来自 glTF 里的 bounds 字段）、`GltfMeshName`、`GltfMaterialName`、`GltfExtras` 以及相机、灯光、动画和蒙皮组件。全部建好后，把整个临时 `World` 打包成 `WorldAsset::new(world)` 存为场景资产，最后返回顶层的 `Gltf` 容器资产（里面按列表和按名字索引着全部场景、网格、材质、节点和动画的 `Handle`）。

## 第 3 站：渲染语义注入（`GltfExtensionHandler`）

如果启用了官方 `bevy_pbr`，它注册的 `GltfExtensionHandlerPbr` 会在加载流程的三个节点介入：

| 钩子方法 | 做的事情 |
|---|---|
| `on_root` | 给 glTF 的默认材质也造一份 `StandardMaterial` 兜底 |
| `on_material` | 把渲染无关的 `GltfMaterial` 转成 `StandardMaterial` 资产，子资产标签为 `"Material0/std"` |
| `on_spawn_mesh_and_material` | 往对应的网格实体上插入 `MeshMaterial3d(handle)` 组件 |

这套架构的意义在于：**加载器只负责产出中立数据，由具体的渲染模块决定渲染语义**。

需要注意一点实测事实：在我们的自研渲染器宿主壳里，禁掉 `RenderPlugin` 时 `PbrPlugin` 也必须一并禁用（详见 [DefaultPlugins 分类清单](DefaultPlugins分类.md)），因此 `GltfExtensionHandlerPbr` 不会运行。这反而留出了一条很干净的接入缝——自研渲染器既可以直接消费 `GltfMaterial` 数据，也可以注册一个自己的 `GltfExtensionHandler`，在模型加载阶段就把材质转换成自研 bindless（无绑定描述符）材质池所需的格式。

## 第 4 站：实例化进主世界，以及数据留在哪

拿到场景的 `Handle<WorldAsset>` 后，在主世界里只需一行 `commands.spawn(WorldAssetRoot(handle))`：

1. `WorldAssetRoot` 上的组件 `Add` 钩子会接手后续工作：等场景资产及所有依赖子资产全部就绪后，在每帧 `Update` 和 `PostUpdate` 之间的 `SpawnScene` 调度阶段，把整棵实体树展开到主 `World` 里。
2. 展开后的实体保留了 `ChildOf` / `Children` 层级，在 `PostUpdate` 里经过变换传播自动算出 `GlobalTransform`。
3. 到了渲染数据采集阶段，系统只需 `Query<(&Mesh3d, &GlobalTransform)>`，再拿着 `Mesh3d` 里的句柄去 `Res<Assets<Mesh>>` 读顶点和索引即可。

### `RenderAssetUsages`：声明这份数据给谁用

`RenderAssetUsages` 是一个位标志，包含两位：`MAIN_WORLD`（`1 << 0`）和 `RENDER_WORLD`（`1 << 1`），默认两位全开：

- **启用官方 `RenderPlugin` 时**：如果一份网格只标了 `RENDER_WORLD`，官方提取阶段把数据搬到 `RenderApp` 后就会释放主世界里的那份 CPU 数据，节省内存。
- **禁用 `RenderPlugin` 时（本项目宿主壳）**：没有任何系统会把数据搬走或释放，`Assets<Mesh>` 里的顶点和索引数据永远留在主世界里随时可读；为了语义更清晰，也可以在加载设置里显式配置成只留 `MAIN_WORLD`。

这个概念很像 Unity 里网格的 `Read/Write Enabled` 开关，本质上是在声明一份几何数据“传进 GPU 之后，CPU 侧还需不需要继续保留”。

## 与 `frenderer` 同链路对比

拿之前做过的传统 Vulkan 渲染器 `frenderer` 来对比同一条加载链路，架构差异一眼就能看出来：

```text
frenderer 链路：
FBX ──外部工具 FBX2glTF.exe──▶ glb（按文件哈希缓存）
   └─ 同一个 gltf crate 解析 → 构造自有的 Model / Mesh / Primitive 树
        ├─ 固定 7 属性交错顶点布局，无条件跑 mikktspace 算切线
        └─ 手动开线程 + mpsc 通道 + LoadingObject 状态机，每帧 try_recv 收货
             └─ 在主互斥锁（main_mutex）下逐图元立刻走暂存缓冲上传到显存
                （每个缓冲单独分配显存并单次提交，没有合批也没有显存分配器）
   └─ 绘制阶段：每帧现场收集可见图元成 RenderElement（裸 vk::Buffer + 索引数）
      → 排序 → 逐个绑定管线、顶点/索引缓冲与描述符集
```

逐项对比两套方案：

| 对比维度 | Bevy | `frenderer` |
|---|---|---|
| 解析库 | `gltf` crate | 同一个 `gltf` crate |
| 顶点布局 | 按语义分列存储 | 固定 7 个属性的交错结构体 |
| 缺失属性补全 | 按需计算（缺了且需要才算） | 无条件全算 |
| 数据存放位置 | `Assets<T>` 中央仓库，渲染器自行按需读取 | 解析完直接传进 GPU 显存缓冲 |
| 资产身份标识 | `Handle` / `AssetId`（可比较、可放进组件、区分强弱引用） | `Vec` 下标加裸 Vulkan 句柄 |
| 重复加载去重 | `AssetServer` 按 `"路径#label"` 自动去重 | 没有去重，同一模型引用两次就占两份显存 |
| GPU 上传时机 | 加载器完全不管，交给渲染器按自己策略批量或增量上传 | 加载完立刻在主互斥锁下同步上传，容易卡住主线程 |
| 场景树结构 | `WorldAsset` 展开成标准 ECS 实体树 | `*mut RenderObject` 裸指针树 |
| 热重载 | 文件监听 + `AssetEvent`，粒度细到单个资产 | 监听到变更后整模型重新加载；着色器重建时调用全局 `device_wait_idle` |
| 卸载回收 | 强句柄引用计数归零后自动回收 | 每个资源在 `Drop` 里直接调 `device_wait_idle` |

`frenderer` 最薄弱的环节就是资源管理层：缺少句柄、引用计数和去重机制，上传和销毁又频繁卡全局等待，场景一大就会同时遇到卡顿和显存膨胀。反过来，Bevy 现成提供的 `AssetServer` 自动去重与 `Handle` / `AssetId` 体系，正好可以作为自研渲染器 bindless 资源池的键和常驻/卸载依据。

## 与 Unity 的概念对照

| Bevy 概念 | Unity 对应概念 |
|---|---|
| `AssetServer.load("m.gltf#Mesh0")` | Addressables 加载加子资源寻址（或 `ModelImporter` 子资源） |
| `Gltf` 顶层容器资产 | 导入后的 `.fbx` Model 资产（内含子 Mesh 和 Material） |
| `Mesh3d` 组件 | `MeshFilter` |
| `MeshMaterial3d` 组件 | `MeshRenderer` 上的材质引用 |
| `WorldAssetRoot` | `Instantiate(prefab)` |
| `RenderAssetUsages` | 网格的 `Read/Write Enabled` 开关 |
| `GltfExtensionHandler` | `AssetPostprocessor`（导入管线扩展钩子） |

## 对自研渲染器项目的启发

1. **不用重复写解析层**：`GltfLoader` 已经帮我们把 `.gltf` / `.glb` 解析成了规范的 `Mesh` 和 `GltfMaterial` 资产，自研渲染器直接通过查询和 `Assets<Mesh>` 取数即可。
2. **主世界顶点数据随时可用**：禁用 `RenderPlugin` 后不会有系统清掉主世界里的 `Assets<Mesh>`，直接读取即可；也可以把加载设置配成 `MAIN_WORLD` 表明意图。
3. **材质接入很灵活**：自研渲染器既可以直接消费 `GltfMaterial` 的字段和贴图句柄，也可以在需要时注册自定义 `GltfExtensionHandler`，把材质预处理成自己想要的格式。
4. **注意图元粒度带来的实体数量膨胀**：一个 glTF 图元会变成一个 `Mesh` 资产和一个 `Mesh3d` 实体。面对汽车、建筑等拆得很细的大场景模型时，实体数量会迅速放大，这也是后续做网格合并（如合并同类静态子网格）的重要动机。
5. **增量上传的基础设施已经齐备**：强弱 `Handle` 对应资产驻留与释放，`AssetEvent` 和 `Changed<Mesh>` 对应脏标记通知，完全可以取代 `frenderer` 那种“整模型重载 + 全局等待”的粗糙做法。

## 相关阅读

- [BSN 场景语法与 Unity 场景对比](BSN场景语法与Unity场景对比.md)
- [数据层全景：World、Entity、Resource 与 Asset](数据层全景：World、Entity、Resource与Asset.md)
- [DefaultPlugins 分类清单](DefaultPlugins分类.md)
- [关系与层级：ChildOf、Children 与变换传播](关系与层级：ChildOf、Children与变换传播.md)

> 注：本文基于 Bevy 0.19.1 / 0.20.0-dev 本地源码整理，具体实现请以对应符号名为准。
