# 材质交接面：StandardMaterial 与 GltfExtensionHandlerPbr 在数据链里的位置

在禁用 Bevy 官方渲染插件之后，为什么我们还要专门接入 `StandardMaterial`（Bevy 内置的标准 PBR 材质数据结构）并照着官方的 `GltfExtensionHandlerPbr` 写一个回调？这篇机制讲解把它们的分工讲清楚。**Bevy 负责管“材质有哪些属性、什么时候加载完成”（语义与生命周期），我们的自研渲染器负责管“这些材质在 GPU 上怎么画”；`StandardMaterial` 是两边约定的统一数据格式，而 `GltfExtensionHandlerPbr` 是在模型加载现场把 glTF 材质翻译进这份格式的装配工。**

如果不把这条链路接起来，后果不是程序崩溃，而是**静默缺材质**：glTF 模型照常加载、实体树照常展开，但每个子网格实体身上只有 `Mesh3d`（形状），没有 `MeshMaterial3d`（材质），到了采集阶段只能拿到一堆“知道长什么样、不知道贴什么图”的裸网格，取数链路在源头就断了。

> 延伸阅读：代码实现与验证结果见《[材质缝接线：自写 AshMaterialHook 三钩子](3.1.1-材质缝接线：自写AshMaterialHook三钩子.md)》；glTF 加载完整链路见《[glTF 加载链路：从磁盘到 Mesh3d](../../1-熟悉Bevy结构/材料/glTF加载链路：从磁盘到Mesh3d.md)》。

## 一、为什么 Bevy 要拆成两层：`bevy_gltf` 刻意不管渲染

`bevy_gltf` 在解析模型文件时，只会把文件里的材质读成纯数据结构 `GltfMaterial`（包含底色、金属度、粗糙度、各贴图句柄等约 30 个字段），它完全不知道任何渲染器的存在。

这是 Bevy 刻意做的解耦：`bevy_gltf` 不依赖任何渲染 crate，反过来是由 `bevy_pbr` 去依赖 `bevy_gltf`。正因为这样，我们把官方渲染插件全禁掉之后，glTF 加载链路依然能正常工作（详见《[DefaultPlugins 分类](../../1-熟悉Bevy结构/材料/DefaultPlugins分类.md)》）。

至于“怎么把中性的 `GltfMaterial` 转成渲染器认识的材质并挂到实体上”，Bevy 留了一个公开的扩展回调机制 `GltfExtensionHandler`：谁想做渲染，就在 `GltfExtensionHandlers` 资源里注册自己的处理器，加载器每读到一个材质、每生成一个子网格实体，都会按顺序调用对应的回调。

官方的参与者就是 `GltfExtensionHandlerPbr`，原本由 `PbrPlugin` 注册进去。如果用 Unity 的概念来类比：

- `GltfMaterial` 类似 `ModelImporter` 解析出的原始材质参数；
- `GltfExtensionHandler` 类似 `AssetPostprocessor`，在资产导入现场拦截数据、完成转换并赋给网格；
- `StandardMaterial` 就是转换产出、可供引擎统一管理的标准材质资产。

官方处理器只实现了三个关键回调（其余回调走默认空实现）：

| 回调方法 | 触发时机 | 核心动作 |
|---|---|---|
| `on_root` | 每个 glTF 文件加载开始时调用一次 | 预先生成一份名为 `DefaultMaterial/std` 的兜底材质，给没有指定材质的子网格使用 |
| `on_material` | 每解析到一个 glTF 材质时调用 | 把 `GltfMaterial` 转换成 `StandardMaterial`，以 `{label}/std` 为标签存入 `Assets<StandardMaterial>` |
| `on_spawn_mesh_and_material` | 每生成一个子网格实体时调用 | 按 `{label}/std` 找到对应的材质句柄，给实体挂上 `MeshMaterial3d(handle)`，把实体和材质连起来 |

## 二、接上这条链路给项目带来的四个好处

1. **直接复用官方全套转换逻辑**：glTF 的金属度/粗糙度通道打包、各种贴图通道以及 KHR 扩展（如 clearcoat、anisotropy、specular）非常繁杂，Bevy 已经把转换逻辑封装成了公开函数 `standard_material_from_gltf_material`。直接调用它，我们只需写三钩子骨架，不用自己维护几十个字段的映射表，也不怕 Bevy 升级后漏字段。
2. **让采集系统查得到完整对象**：3.1.4 的场景采集要同时查询 `Mesh3d`、`GlobalTransform` 和 `MeshMaterial3d`，第三项正是靠这个回调在生成实体时自动挂上的。
3. **白得完整的资产生命周期管理**：调用 `init_asset::<StandardMaterial>()` 注册容器后，材质句柄去重和异步依赖追踪都自动生效——只要材质或贴图还没加载完，整个场景就不会错误地报“已就绪”。而且禁用渲染后主世界的 `Assets` 容器一直常驻，步骤 3.3 和 3.4 可以直接按句柄取出 `base_color_texture`，再换算成 bindless（无绑定）贴图槽位。
4. **保证和官方渲染器同源对照**：步骤 3.5 要把自研渲染器和官方 Bevy wgpu 渲染器并排同屏对比。两边读取的是同一份 `StandardMaterial` 数据，画面一旦有差异，就能确定是渲染器实现本身的问题，而不是材质数据解析得不一样。

## 三、为什么必须自己写回调，而不是直接用官方的或事后补挂

直接复用官方 `GltfExtensionHandlerPbr` 有两道硬限制：一是这个结构体被标记为 `pub(crate)`，外部代码根本实例化不了；二是它的注册入口写在 `PbrPlugin` 里，而 `PbrPlugin` 在禁用渲染的宿主里会因为缺少 `Assets<Shader>` 等资源直接启动失败。

好在扩展缝本身完全是公开的：`GltfExtensionHandler` trait 和 `GltfExtensionHandlers` 资源都可以自由访问，glTF 的各类 KHR 扩展本来也是走这套机制。所以我们做的事情其实很单纯——**把原本的“wgpu 渲染器回调”换成“ash 渲染器回调”（`AshMaterialHook`），内部的字段翻译依然调用官方的公开函数**。

那为什么不干脆等整个模型加载完之后，再写一段代码遍历 `Gltf` 资产、手动给实体补挂材质呢？因为官方回调跑在加载器的标准时序里，子资产标签（`{label}/std`）与加载器的依赖追踪天然对齐，还自带 `on_root` 兜底处理；如果改成加载后再事后打补丁，就得自己做二次寻址、还要处理异步展开时序，既脆弱又绕弯路。

## 四、清晰的边界：只借 CPU 数据，不碰 wgpu 渲染

接入 `StandardMaterial` 并不等于把 Bevy 的 wgpu 材质系统拉回来了，我们只取其中一半：

- **接进来的部分**：纯 CPU 侧的材质属性数据，比如 `base_color`、各贴图句柄、`unlit`、`alpha_mode`、`cull_mode` 等，把它当成一份规范的材质数据容器来用。
- **不接进来的部分**：它挂在 wgpu 渲染栈上的 GPU 实现（如 `AsBindGroup`、`MaterialPipeline` 和官方 PBR 着色器），这一半已经随渲染插件禁用，由我们自己在 3.3 和 3.4 用 bindless 描述符和自研管线替代。
- **步骤 3.3 到 3.5 实际用到的字段**：`base_color_texture`（把 `Handle<Image>` 上传为 `VkImage` 并分配 set 0 槽位）、`base_color` 颜色系数（通过 push constant 传入）、以及 `unlit` 和 `alpha_mode`。
- **后续扩展空间**：将来如果自研渲染器需要补充专属的材质参数，直接在 `AshMaterialHook::on_material` 里对转换后的结果做二次加工即可，控制权完全掌握在我们自己手里。

## 五、总结回顾

整条材质交接链路可以压缩成一句话：**回调处理器负责在模型加载现场把 glTF 材质翻译成标准语义（翻译发生在加载时，而不是渲染时），`StandardMaterial` 是双方共用的数据容器，渲染器在需要时直接去资产容器里按句柄读取。** Bevy 管语义和生命周期，我们管 GPU 表示，两者的交接面就是这两个角色。
