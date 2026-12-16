# bevy_remote：BRP 远程协议与自定义方法

开发图形渲染器时，经常需要从程序外部查看引擎内部状态——比如当前 World 里有哪些实体、某个组件的值是多少、渲染器的显存预算和耗时怎样，甚至直接用 Python 脚本自动化移动相机、切开关、跑回归压测。Bevy 官方自带的 `bevy_remote` 正是为此而生：它通过本机 HTTP 端口上的 JSON-RPC 2.0 协议，把正在运行的 Bevy World 变成一个可以远程读写、订阅变化、查询调度结构的服务端，这套协议就叫 **BRP（Bevy Remote Protocol，Bevy 远程协议）**。

**`bevy_remote` 不是独立的命令行工具，而是嵌在应用进程里的插件库；你注册进去的每一个自定义远程方法，本质上都是一个普通的 Bevy system。**

## 1. 它是进程内插件库，不是命令行工具

启用 BRP 只需要把两个插件装进 Bevy App：`RemotePlugin`（协议核心）和 `RemoteHttpPlugin`（HTTP 网络传输）。它们会在**你的游戏或渲染器自己的进程里**启动一个本机 HTTP 服务器，默认监听 `127.0.0.1:15702`。

客户端形态完全不限——`curl`、PowerShell、Python 脚本、网页控制台或第三方 GUI 都能直接发 POST 请求。Bevy 仓库里的 `examples/remote/client.rs` 只是一个 158 行的命令行演示客户端，并不是独立发布的工具；名字相近的社区项目 `bevy_cli` 是脚手架和构建工具，和 `bevy_remote` 毫无关系。

## 2. 协议与传输两层解耦：请求怎样按帧执行

`bevy_remote` 把“怎么解析和分发请求”与“请求怎么通过网络传进来”分成了两层：

- **协议核心 `RemotePlugin`（`bevy_remote/src/lib.rs:596`）**：内部维护一张方法注册表 `RemoteMethods`（`HashMap<方法名, handler>`）。每个处理函数（handler）本身就是一个已注册的 Bevy system，签名为 `SystemId<In<Option<Value>>, BrpResult>`——输入参数是请求里 `params` 字段的 JSON，返回值会被序列化为 JSON 响应。所有到来的请求都在专门的 `RemoteLast` 调度阶段（`Last` 之后）统一执行。这样做天然线程安全，不需要手动加锁，代价是**延迟按帧对齐**：这帧收到修改请求，效果要到下一帧才能看见。
- **网络传输 `RemoteHttpPlugin`（`bevy_remote/src/http.rs:113`）**：基于 `hyper` 和 `smol` 实现的本机 HTTP 服务，在 `Startup` 启动。默认监听 `127.0.0.1:15702`；如果宿主启用了 `bevy_render`，它还会在 `RenderApp` 里另起一个服务监听 `15703`（主端口 + 1），专门查询渲染子世界。有三个行为值得记住：
  - **没有 `RenderApp` 会静默跳过**：源码里找不到 `RenderApp` 就直接返回，所以像 `ash_renderer` 这样禁用了 `bevy_render` 的宿主可以零障碍接入。
  - **WASM 平台没有 HTTP 传输**：门面 crate 按编译目标自动关闭 HTTP 传输。
  - **传输层可替换**：因为协议和传输解耦，除了官方内置的 HTTP 之外，理论上也可以自己换成别的通道。

协议载荷采用标准 JSON-RPC 2.0（`BrpRequest`）：正常回复带 `result` 字段，出错回复带 `error` 字段。错误码除了 JSON-RPC 标准段（如 `-32601` 方法不存在）之外，还有 Bevy 自定义错误段（例如 `-23401 ENTITY_NOT_FOUND`，见 `lib.rs:1469`）。

## 3. Bevy 0.20 内置方法全景

> 注意：Bevy 0.20 把旧版的 `bevy.query` 一类方法名**整体改成了 `world.*` 风格**，直接照抄旧资料会收到 `METHOD_NOT_FOUND`。下表均核对自本仓库 Bevy 0.20.0-dev（主方法常量见 `builtin_methods.rs:46-121`，步进方法见 `stepping_methods.rs`）。

| 分组 | 方法名 | 用途 |
|---|---|---|
| 实体读取 | `world.query` | 按 `with / without` 过滤实体并读取组件值；传入 `option: ["all"]` 可一次抓出全部已反射组件 |
| | `world.list_components` | 列出实体上所有组件的类型名（不需要实现反射） |
| | `world.get_components` | 按实体 ID 读取组件值，`strict` 控制缺组件时直接报错还是放进 `errors` 字段 |
| 实体写入 | `world.spawn_entity` / `insert_components` / `remove_components` / `mutate_components` / `despawn_entity` / `reparent_entities` | 远程生成/销毁实体、增删改组件、调整父子关系 |
| 事件与消息 | `world.trigger_event` / `world.write_message` | 远程触发观察者（observer）事件或写入消息队列 |
| 资源读写 | `world.list_resources` / `get_resources` / `insert_resources` / `remove_resources` / `mutate_resources` | 列出和读写全局 Resource |
| 变化订阅 | `world.get_components+watch` / `list_components+watch` / `observe+watch` | 监听型方法：数据没变化就不回复，有变化才推送 |
| 引擎元信息 | `registry.schema` / `rpc.discover` / `app.info` / `diagnostics.list` · `get` / `schedule.list` / `schedule.graph` | 查询反射类型结构、列出所有可用方法、读取诊断数据和调度图 |
| 帧步进调试 | `stepping.status` / `enable` / `disable` / `step_frame` / `continue_frame` | 在启用 `bevy_debug_stepping` 特性时逐帧单步运行 |

此外，`bevy_remote/src/inspection_methods.rs` 还随插件提供了一组只读检视方法：`world.inspect`、`world.inspect_component`、`world.inspect_component_type`、`world.inspect_resource`、`world.inspect_all_resources`、`world.summarize`（按 archetype 统计全表摘要）和 `registry.component_metadata`。

## 4. 反射边界：哪些能查，哪些必须注册 Reflect

BRP 号称能查看整个 World，但在 Rust 里有没有实现反射（`bevy_reflect`）决定了它能看多深：

- **查“有没有”不依赖反射**：`world.list_components` 以及 `world.query` 的 `with / without / has` 过滤，都只比对组件的全限定类型名。哪怕自己写的组件完全没派生 `Reflect`，照样能查出来有哪些实体挂着它（用 `has` 会返回布尔值）。
- **读或写具体字段值必须走 `bevy_reflect`**：想通过通用内置方法拿到组件里的数值或改写它，该类型必须加上 `#[derive(Reflect)] #[reflect(Component)]` 并调用 `app.register_type::<T>()`，否则 `get_components` 会返回错误。
- **与离线遍历的对照**：如果只需要做一次反射无关的全量盘点，引擎内部有 `World::archetypes()`（通过 `ComponentInfo::name()` 拿全量组件名）和 `world.iter_resources()`。BRP 负责运行时交互式查询，archetype 遍历适合进程内自检，两者互补。

## 5. 自定义方法：处理函数就是 Bevy system，错误路径与调度系统不同

当内置的通用 ECS 增删改查不够用（比如要读取自研渲染器的显存占用、控制阴影质量档位、导出单帧图像）时，可以注册自定义 BRP 方法。

**构建期注册**（调用 `RemotePlugin::with_method_main`，见 `lib.rs:615`）：

```rust
impl Plugin for AshHostPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            RemotePlugin::default()
                .with_method_main("ash_renderer/scene_stats", scene_stats),
            RemoteHttpPlugin::default(),
        ));
    }
}

// 处理函数就是一个普通 system：入参是请求里的 JSON，返回值是响应 JSON
fn scene_stats(
    In(_params): In<Option<Value>>,
    stats: Res<SceneArrivalStats>,
) -> BrpResult {
    Ok(json!({ "entities": stats.entity_count, "images": stats.image_count }))
}
```

**运行期动态注册**也支持：`RemoteMethods` 是一个公开资源（`lib.rs:1058`），任何系统里只要 `world.register_system(handler)` 拿到 `SystemId`，包成 `RemoteMethodSystemId::Instant` 插进去即可生效，而且 `rpc.discover` 会立刻发现这个新方法。

自定义处理函数的能力上限极高：**它甚至可以是独占 `&mut World` 的系统**（内置的 `process_remote_query_request` 就是这么写的）。这意味着远程方法不仅能查数据，还能直接调内部操作函数、发事件、触发已注册的辅助系统。命名上没有硬限制（官方内置用点分，本项目统一用 `ash_renderer/方法名`），注册同名方法会静默覆盖旧实现；如果宿主有 `RenderApp`，还可以用 `with_method_render` 把方法挂到渲染子世界。

这里有一条很关键的错误处理边界，千万别和普通调度系统搞混：

- **普通调度系统**（比如 `Update` / `Last` 里返回 `Result<(), BevyError>` 的系统）出错后会进入 Bevy 的全局错误处理器，由本项目的两级错误通道决定打告警还是优雅退出。
- **BRP 处理函数不走全局错误处理器**：`bevy_remote` 内部通过 `world.run_system_with(id, params)`（`lib.rs:1705`）直接调用它，拿到的 `Err(BrpError)` 会**带着原始错误码原样发回给客户端**，不会触发应用退出。因此在 BRP 方法里应该直接返回 `BrpError` 表达参数非法、对象不存在等协议错误，绝不要 panic。

## 6. ash_renderer 的现行落地：93 个自定义方法与零底层依赖

在 `ash_renderer` 里，BRP 早已不是纸面方案，而是支撑自动压测、参数调试和画质验证的核心远程通道。整个实现收在 `ash_renderer/src/remote/`，由 `AshRemotePlugin`（`src/remote/mod.rs`）作为唯一注册入口，单元测试直接校验注册的自定义方法总数必须严格保持 **93 个**。

### 6.1 四大方法分组与架构边界

`src/remote/` 按职责拆成四个子目录：

- **`edit/`（25 个方法）**：场景读写与输入模拟——包含层级树查询、Transform / 相机 / 太阳方向读写、虚拟鼠标注入、物体克隆与资产柄替换、测试几何体与 LOD 阶梯生成、大场景与 chunk 批量生成，以及运行期动态加载与重载网格/贴图/世界。所有写操作都直接复用 `scene` 机制层的函数，**和 egui 调试面板共用同一套实现**，不会出现两套代码行为不一致的问题。
- **`features/`（60 个方法）**：覆盖所有渲染特性的开关、参数调整、诊断统计和取证导出——包括剔除与 Hi-Z、LOD、分簇光照与透明排序、阴影、天空、IBL、光追、SCGI 全局光照、SSAO、SSR、后处理与校色、颜色示波器、绘制统计、驻留预算与缺口请求。
- **`census/`（8 个方法）**：全帧级监控与对账——包含性能统计与原始样本导出（`perf_stats` / `perf_samples` / `workload`）、持续监控与帧率同步（`monitor_stats` / `frame_sync`）、GPU 缓冲环字节校验（`ring_census`）、LDR 画面导出为 PPM 图像（`frame_dump`）以及管线与描述符布局清单（`layout_contract`）。
- **`common/`**：公共辅助件——参数解析与错误码映射（`params.rs`），以及供 CPU 参照校验用的相机矩阵计算（`cpu_reference.rs`）。

经过全仓重构后，`src/remote/` 守住了两条极干净的架构边界：

1. **零 `ash::vk` 依赖，零底层 GPU 读回代码**：`remote` 层不再直接碰任何 Vulkan 句柄、命令缓冲或 staging 读回。需要从 GPU 读回数据并解码时，全部委托给 `render` 层各功能模块暴露的 `*_port` 控制面（例如 `post_port`、`gi_port`、`ibl_port`、`ray_tracing_port`、`ssao_port`、`reflection_port`、`visibility_port`、`ring_census_port`），`remote` 只做 JSON 参数翻译和响应组装。
2. **与 `overlay` 和 `driver` 彻底解耦**：`remote` 只向下依赖 `scene`、`render`、`common`，不被任何其他模块引用，在 `main.rs` 里直接装配。它直接读取 `scene` 和 `render` 的状态，与 `overlay` 同源而不绕道 `overlay`。

### 6.2 端口隔离、安全边界与 Web Console 预留

- **开发版与正式版自动错开端口**（`src/remote/mod.rs:266-300`）：从 Cargo 构建目录 `target/<profile>/` 启动的开发实例默认使用 `15702`；拷到 `publish/` 运行的正式版自动切换到 `15710`（`PUBLISHED_PORT`），避免自动测试脚本误打到正在游玩的实例。设置环境变量 `ASH_BRP_PORT` 可以覆盖默认端口；如果存在 `RenderApp`，其端口会自动跟随为主端口 + 1。
- **仅限本机开发调试**：BRP 默认只绑定回环地址 `127.0.0.1`，**完全没有身份鉴权**，绝不能绑定到 `0.0.0.0` 对外暴露。
- **未来若接 Web Console**：前端网页直接用 `fetch` 发 JSON-RPC 请求即可，不必另起后端服务；`RemoteHttpPlugin` 也预留了 `with_headers` 可以加 CORS 响应头（不过 `OPTIONS` 预检请求是否完整支持需要开工前实测验证）。另外，前端应优先调用 `ash_renderer/*` 这类语义清晰的业务接口，不要在前端手拼反射类型名去调裸 ECS 方法。官方 Bevy Editor 未来也很可能架在 BRP 之上，详见[《Bevy 编辑器路线与代码热重载》](../../开发步骤/1-熟悉Bevy结构/材料/Bevy编辑器路线与代码热重载.md)。

## 7. 官方内置检视栈：bevy_inspector 的三层设计与实测取舍

Bevy 0.20 源码树里其实还自带了一套官方检视器 `bevy_inspector`，采用“UI 层 + 数据层 + 协议层 + ECS 遍历器”的分层设计：

| 层级 | 源码位置 | 核心内容 |
|---|---|---|
| UI 界面层 | `crates/bevy_inspector/` | 实体层级树和选中详情面板，建在 `bevy_ui` + `bevy_feathers` + `bevy_picking` 之上；每帧把 World 同步成 UI 树，以没有 `ChildOf` 的实体作根，支持开启 `remote` 特性通过 BRP 远程检视另一个进程 |
| 数据模型层 | `bevy_dev_tools::inspection/` | 把数据和 UI 拆开：实体/组件/资源检视、按 archetype 汇总的 `world_summary`、标签解析和模糊搜索，完全不依赖渲染 |
| 协议方法层 | `bevy_remote/src/inspection_methods.rs` | `world.inspect` / `world.summarize` / `registry.component_metadata` 等只读 BRP 方法 |
| ECS 遍历工具 | `bevy_ecs/src/relationship/relationship_query.rs` | 现成的 `iter_descendants`、`iter_descendants_depth_first` 和 `iter_ancestors` 迭代器 |

可以直接跑官方示例体验本地检视和跨进程远程检视：

```bash
# 本机检视自己的 World（加上 debug 特性可显示未注册反射类型的可读名称）
cargo run --example local_inspector --features="bevy_inspector,debug"

# 跨进程远程检视：终端 1 启动服务端，终端 2 启动检视面板客户端
cargo run --example server --features="bevy_remote"
cargo run --example remote_inspector --features="bevy_inspector,bevy_remote_client"
```

对 `ash_renderer` 来说，实测与评估后的取舍非常清晰：

- **前端 UI 既挂不上也不打算照搬**：`bevy_inspector` 跑在 `bevy_ui_render` 上，我们禁用了 `bevy_render` 根本挂不上；而且实际运行 `local_inspector` 时画面明显闪烁卡顿（推测是大规模节点下保留模式 UI 树同步与全量重排开销过大，未做源码级逐行确认）。所以窗口内检视面板继续走自研的 `egui` 路线。
- **后端数据模型与协议设计很值得复用**：`bevy_dev_tools::inspection` 把组件分组、标签解析、选中项映射与界面剥离的思路非常干净；BRP 自带的 `world.inspect` 和 `world.summarize` 可以直接用来查场景状态，官方 `remote_inspector` 甚至还能直接连上我们宿主的 `15702` 端口当现成客户端用。

## 8. 启用依赖与源码索引

启用 BRP 只需要在 `Cargo.toml` 里给 `bevy` 加上 `features = ["bevy_remote"]`，并在业务 crate 里引入 `serde_json` 用来处理请求和响应的 `Value`。代码里挂上两行插件就能跑通：

```rust
app.add_plugins((RemotePlugin::default(), RemoteHttpPlugin::default()));
```

| 源码位置 | 关键符号与内容 |
|---|---|
| `crates/bevy_remote/src/lib.rs` | 协议核心：`RemotePlugin`（:596）、自定义方法注册（:615-666）、内置注册（:889-919）、`RemoteLast` / `RemoteSystems`（:993/999）、`RemoteMethods`（:1047）、`BrpRequest`（:1122）、`BrpError` / 错误码（:1386/1469）、`BrpResult`（:1510） |
| `crates/bevy_remote/src/http.rs` | HTTP 传输：`DEFAULT_PORT`（:52）、`Headers`（:68）、`RemoteHttpPlugin`（:113）、CORS 响应头示例（:184-194） |
| `crates/bevy_remote/src/builtin_methods.rs` | 内置方法常量（:46-121）、独占 `&mut World` 处理函数样例（:920）、`rpc.discover` 实现（:1146） |
| `examples/remote/` | `server.rs`（最小服务端）、`client.rs`（Rust 客户端示例）、`integration_test.rs` |
| `ash_renderer/src/remote/` | 本项目 93 个自定义 BRP 方法的注册单点（`mod.rs`）与 `edit/`、`features/`、`census/`、`common/` 实现 |

> 源码说明：Bevy 上游行号基于本仓库 Bevy 0.20.0-dev 快照（2026-10 时点），上游更新后可能偏移，请以符号名为准；`ash_renderer/src/remote/` 的分组与方法总数核对自步骤 13 收官后的现行代码。
