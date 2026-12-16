# 资产加载方案对照：frenderer、Addressables、UE 与 Bevy 怎么处理异步加载

比较不同引擎的异步加载时，很容易陷入“谁比谁更好”的争论——比如轻量自研渲染器 `frenderer` 也能做到异步加载不卡主循环、等加载完再显示，那它和 Bevy、Unity Addressables、Unreal Engine 到底差在哪里？

**任何资产加载方案都可以拆成“四个基础能力 + 一个运营分发层”；这四个方案并不是简单的高低之分，而是站在同一条光谱的不同位置——引擎把哪一层留白了，哪一块就得由使用它的项目自己补齐。**

本文配合 [4.3 段总览](README.md) 与 [4.3 施工记录](4.3.1-4.3.4-异步就绪施工记录：pending账面、失败取消与动态加载.md) 阅读，其中对 `frenderer` 的拆解来自本地源码 `F:\okzkx\rust-frenderer` 的逐文件实读。

## 一、拆解任何资产方案的五个维度

评价或对比任何一套资产加载系统，都可以按下面五件事逐项拆开看：

1. **IO 抽象**：原始字节从哪儿来（本地磁盘、网络、远程进程服务）？想换一种数据源时要改几层代码？
2. **依赖编排**：一个场景或模型依赖的贴图、材质、子网格由谁来组织加载？是手写递归一个个等，还是按依赖图整批调度？怎么通知调用方“全部依赖都齐了”？
3. **就绪语义**：什么时候才算“能用”？加载等待中、加载失败、请求被取消这几种状态，调用方能不能清楚观测和处理？
4. **卸载策略**：资源不用了怎么收回内存和显存？靠引用计数还是靠垃圾回收（GC）？按单个资源回收还是按资源包整包回收？
5. **运营分发层**：包不包含分组打包、逻辑地址目录（Catalog）、热更新和 CDN 远程分发？成熟商业引擎通常会做厚这一层，而轻量框架往往刻意不做。

## 二、frenderer：后台线程搬运 + 全局互斥锁 + 阻塞式交接

`frenderer` 的模型加载链（`remote/renderer/src/renderers/remote_model_renderer.rs:45`）和环境贴图加载链（`controllers/environment/mod.rs:125`）采用的是同一种写法：

```rust
thread_spawn(move || {
    let bytes = client().load_file(...)?;      // 子线程：网络取数 + 解析（真正异步的半边）
    let gltf = gltf::Gltf::from_slice(&bytes)?;
    lock_mutex!(main_mutex());                  // 全局互斥锁
    let model = Model::from_gltf(...)?;         // 锁内建 GPU 资源（逐个图元 wait_idle）
});
```

从结构上看，它有四个非常鲜明的特征：

- **线程模型**：每次加载手动启动一个裸 `std::thread`，放出去就不管结果（出错后只记一行 warn 日志并吞掉错误）。
- **交接方式**：数据读完后先抢占全局互斥锁 `main_mutex()`；贴图链甚至在锁里直接调用 `device_wait_idle()` 让整个 GPU 停下来，再更新描述符并替换场景状态。
- **完成后才可见**：用对象级的 `Option<Model>` 占位。每帧录制绘制命令时调用 `handle_loaded()` 轮询通道，收到结果才把 `None` 换成 `Some`；加载完成之前，渲染状态里压根没有这个物体。
- **缺失的另一半**：没有等待/失败/取消状态追踪（失败只打一行警告，调用方永远等不到回应）；没有取消保护（加载期间即便物体被删了，后台闭包结束后仍可能把结果写回场景导致错误复活）；没有按身份去重（同一个文件加载两次就会创建两份独立的 GPU 资源）。

所以，`frenderer` 的“不卡顿”其实只做对了一半：文件读取和解析确实放在子线程里，加载期间主循环不会被 IO 堵住；但在**交接进 GPU 的那一瞬间**，子线程拿着全局锁逐个图元建缓冲区并等 GPU 空闲，主线程只要碰状态就得等锁。在低频加载小模型时人眼察觉不到，但停顿并没有被消灭，只是被粗粒度交接藏了起来。

**它和我们步骤 4.3 的真正分水岭就在交接时序**：两边在“加载完之前不画”上思路一致（`frenderer` 用 `Option` 占位，我们用实体记录表占位 + 未驻留直接跳过绘制）；但交接时，`frenderer` 靠“全停下来再换”（全局互斥锁 + `device_wait_idle`）买安全，而 4.3 靠“就绪状态表 + GPU 上传完成序号”实现不停帧交接——CPU 侧登记等待是 O(1) 操作，GPU 侧靠时间线信号量衔接，没有全局锁也没有 `wait_idle`，并且清楚知道等待了多少帧、失败了几个、取消了几个。

## 三、Unity Addressables：地址层解耦与 Bundle 分组打包

Unity Addressables 的主链是：**逻辑地址字符串 → Catalog（把地址映射到具体的 AssetBundle 和包内偏移）→ Provider（按资源类型选解码器）→ `AsyncOperationHandle` + 引用计数**。

它最核心的价值落在运营和分发层：

- **按 Bundle 分组打包**：下载和卸载都以 Bundle 为单位，但代价是跨 Bundle 依赖容易造成资产重复打包，合理拆分 Bundle 粒度一直是项目里出了名的调优难点。
- **标签（Label）与目录批量寻址**：可以按标签一次加载或预热一组资源，业务代码不用关心文件具体放在本地还是远端。
- **远程 CDN 分发**：天然支持把资源包托管到远端服务器，按需下载和热更新。

在执行模型上，Addressables 由主线程发起请求、工作线程做 IO、完成后在主线程 `Update` 里派发回调——就绪轮询的思路其实和 `frenderer` 的 `handle_loaded` 差不多，只是由官方做成了标准化接口。

## 四、Unreal Engine：从离线烘焙到依赖图整批加载

UE 是四个方案里最完整也最重的一整条工业管线，五个维度全部拉满：

- **IO 层**：所有资产先离线烘焙（cook）成平台专用格式，再打进 pak 包或 ZenStorage，运行时通过统一异步 IO 层（`IOBatch`）批量预读。
- **依赖编排（强项）**：`AsyncLoadingThread` 会把“加载一个对象”展开成整张依赖图的批量任务。调用方请求一个 `FSoftObjectPath`（软对象路径），加载线程顺着 import 依赖链把整棵依赖树全部挂进异步队列，**等所有依赖都加载完成后才统一触发回调**（`FStreamableManager::RequestAsyncLoad`）。这和 Bevy 的 `LoadedWithDependencies` 语义完全对应。
- **就绪语义**：通过 `TSoftObjectPtr`（软引用）和 `StreamableHandle`（用 RAII 管理加载句柄的生命周期）表达资源是否就绪，路径改名或迁移走 `CoreRedirects` 重定向。
- **卸载策略**：不靠句柄引用计数，而是靠整套引擎的垃圾回收（GC）可达性标记清除——这是它和 Unity Addressables 最大的设计分野。
- **运营层**：自带 `AssetRegistry`（离线生成的依赖索引缓存，加载文件之前就能查依赖图）、`PrimaryAssetId` 资源分组以及 pak 补丁体系。

## 五、Bevy（0.20-dev）：把核心拆成五个独立接口的薄中间层

Bevy 的 `crates/bevy_asset/src/` 没有打包一个庞大的黑盒，而是把资产系统的前四个基础能力清晰地拆成了五个可替换的层：

```text
AssetServer（对外接口：load::<T>(path) → Handle，句柄先返回、内容后到货）
   ├─ io/：AssetReader trait（io/mod.rs）——数据源完全可插拔
   ├─ loader.rs：AssetLoader 按文件扩展名注册解码器
   ├─ 依赖编排：加载器内通过 load_context 挂载依赖 → 形成有向无环图（DAG）→ 全齐后发出 LoadedWithDependencies
   ├─ processor/：AssetProcessor 离线导入管线（AssetMode::Processed，定位接近 UE 的 cook）
   └─ Assets<T>：强引用计数容器 + 五种 AssetEvent + AssetLoadFailedEvent
```

它有几个非常鲜明的取舍：

- **异步执行与去重**：加载任务运行在 `IoTaskPool` 异步线程池里（`server/mod.rs`），同一路径的重复请求会自动合并；加载完成后通过帧级事件队列分发给各系统。
- **IO 完全接口化**：因为 `AssetReader` 是一个 trait，像 `frenderer` 那样“从独立资产服务进程拉取文件”的架构，在 Bevy 里不需要另起炉灶，只要实现一个对接远程服务的 `AssetReader` 就能无缝接入。`frenderer` 把五件事揉进了一个加载函数，而 Bevy 把它们拆开了。
- **离线导入但没有打包器**：`AssetProcessor` 会把源资产预处理并输出 `.meta` 和 `processed_assets`，但粒度止步于“处理后的单个文件”，**不提供 pak 或 AssetBundle 式打包**。
- **内置热重载**：打开 `file_watcher` 特性（`io/file/mod.rs`）就能监听磁盘改动并自动重载（4.4 阶段已接入）。
- **刻意不做运营层**：没有 Addressables 式的 Catalog、分组、标签和 CDN 分发，也没有 UE 的 pak 与离线依赖索引。Bevy 的立场是把前四件做成极简内核，把第五件运营层留给社区生态或业务项目自己决定。

## 六、横向对比与选型思路

| 方案 | IO 抽象 | 依赖编排 | 就绪语义 | 卸载策略 | 运营分发层 |
|---|---|---|---|---|---|
| `frenderer` | 远程 RPC 服务（可用） | 手写递归，无依赖图 | 对象级 `Option` 占位 | 基本缺失 | 有独立的离线转换服务 |
| Unity Addressables | `Provider` 插件体系 | 编辑器与运行时双轨管理 | `AsyncOperationHandle` | 按 Bundle 粒度引用计数 | 最完善（Catalog / CDN / Label） |
| Unreal Engine | 统一异步 IO + pak | **依赖图整批异步调度（最强）** | 软引用 + `StreamableHandle` | GC 可达性回收 | 最厚重（AssetRegistry / 补丁） |
| Bevy | **`AssetReader` trait（最干净）** | 异步任务图 + 依赖 DAG | 句柄 + 完整事件族 | CPU 侧引用计数（GPU 回收需渲染器自管） | 刻意不做 |

不同项目按需求对号入座即可：

- **商业手游或需要热更新、远程目录管理的项目**：Unity Addressables 省心，运营层开箱即用。
- **超大规模开放世界流送、需要深度定制 IO 与依赖图的项目**：UE 的整套重型体系最稳。
- **学习渲染器架构或轻量中小型项目**：Bevy 的薄中间层最合适——前四件基础能力的每一根线都看得见、摸得着。

回头看 `ash_renderer` 自己走过的路也能印证这一点：步骤 3.1.2 接住占位句柄、步骤 4.3 补齐等待/失败/取消追踪、步骤 4.4 补齐 GPU 显存与槽位回收，做的恰好就是 Bevy 刻意留给渲染器自己掌控的“就绪状态管理”和“GPU 侧资源回收”这两块。
