# 施工计划：测试场景分类落位与Agy插件Remote协同三段拆解

本计划明确划清测试场景管理的职责边界——所有场景清单、封面预览、机位书签、光照预设与可视化切换界面全部放在外置 Antigravity 插件 `agy-scenes` 中经 Remote（BRP）远程控制，绝不把场景管理做进渲染器本体；仓库与渲染器侧只做三件事：按 `agy-scenes` 五大分类统一规范全部测试场景（含现役三场景与步骤 18～20 未来场景）的文件夹落位路径并把现役三场景归位、给渲染器补一个纯底层的远程卸载接口与显存回收闭环（配合既有加载接口实现免重启切换）、最后把 `agy-scenes` 插件的远程编排与实机联调彻底跑通，为后续步骤 17～20 多场景高频切场验收打好干净地基；本计划不往渲染器内塞入场景清单解析、短名查表或 Egui 场景面板，也不改动任何渲染画质算法。

> 状态：**⬜ 已立案待开工（2026-12-20 修订定案）** ｜ 所属步骤：[步骤 16：场景管理](README.md) ｜ 编号核验：步骤 16 尚未开工，按用户纠偏修订为三段（`16.1`～`16.3`） ｜ 场景档案真源：[`.agents/docs/场景管理/`](../../场景管理/README.md)

---

## 一、职责边界与当前现状核实

先讲清最重要的一条总分工：**“场景管理”是外置 Agy 插件（`agy-scenes`）的事，不是 `ash_renderer` 渲染器本体的事**。`ash_renderer` 只管认路径加载模型、把旧模型干干净净卸掉、接受远程调相机与光照；至于项目里有哪些测试场景、每个场景放在哪、长什么样、配哪些固定验收机位和太阳预设、点哪张卡片切换场景，全部由 `agy-scenes` 读取 `.agents/docs/场景管理/` 并通过启动参数和 BRP 远程接口指挥 `ash_renderer` 完成。

以下现状均基于 2026-12-20 仓库当前源码、目录与 `agy-scenes` 插件源码逐项核实：

1. **现役三大测试场景散落在 `assets/` 根目录，与 Bevy 上游资产混放**：属实（出处：仓库根 `assets/` 目录与 `.git/info/exclude`）。目前 `ash_renderer` 资产根目录固定指向仓库根 `assets/`（出处：`ash_renderer/src/main.rs` 资产插件配置与 `ash_renderer/crates/ash_scene/src/mechanism/assets/gltf_stream/gltf_stream_manager.rs` 路径解析）。现役三个场景分别散放于 `assets/sponza/glTF/Sponza.gltf`、`assets/zero_day/zero_day_measure_one.glb`、`assets/emerald/emerald_square_day/EmeraldSquare_Day.gltf`，与 Bevy 上游自带的 15 个目录（`models/`、`textures/`、`shaders/` 等）平级混放，每加一个新场景都要往 `.git/info/exclude` 手工补一行规则，且尚未与 `agy-scenes` 的五大分类目录结构对齐。
2. **渲染器默认路径与多条测试脚本写死了旧根目录路径**：属实（出处：`ash_renderer/crates/ash_scene/src/content/world_asset.rs` 默认常量 `SPONZA`、`gltf_stream_manager.rs` 流式单测常量、`ash_renderer/README.md`，以及 `tools/brp.py`、`tools/gi_acceptance.py`、`tools/gi_limits.py`、`tools/gi_stress.py`、`tools/scene_sponza.py`、`tools/scene_zero_day.py`、`tools/shadow_test.py`）。搬迁至统一分类目录后，只需同步这些纯文件路径常量与脚本参数即可，无需在渲染器里新增任何场景名册或短名解析代码。
3. **渲染器已具备 `agy-scenes` 远程控制所需的大部分接口，唯独缺少“干净卸载当前场景”的底层动作**：属实（出处：`ash_renderer/crates/ash_remote/src/lib.rs` 现役 106 个远程方法、`ash_renderer/crates/ash_remote/src/edit/assets.rs` 的 `ash_renderer/load_world`、`ash_renderer/crates/ash_remote/src/features/streaming.rs` 的 `ash_renderer/streaming_stats`）。
   - 启动加载（`--scene <相对路径>`、`--scene-loader stream|legacy`）、远程调相机（`set_camera` / `camera_get`）、调太阳（`sun_set` / `sun_get`）、调曝光（`exposure_set` / `exposure_get`）、查加载进度与当前场景路径（`streaming_stats` 中的 `scene.path`）全部现成可用；
   - 远程动态加载 `ash_renderer/load_world` 底层调用 `load_world_scene_with_mode`（出处：`ash_renderer/crates/ash_scene/src/mechanism/editing/object_ops.rs`），它不会触发启动期的自动框景 `SceneAutoFrame`（该资源只在启动进场覆写 `--scene` 时插入，出处：`world_asset.rs` 与 `camera.rs`），因此不会抢占远程设好的机位；
   - 但 `load_world` 只负责往当前世界里新挂一棵场景根实体，既不会销毁旧场景根、也不会取消后台工作池里还没解码完的旧场景网格/贴图任务（出处：`gltf_stream_manager.rs` 与 `ash_renderer/crates/ash_common/src/priority_worker_pool.rs` 尚无代次号与清空队列机制）。
4. **渲染器已有成熟的延迟回收队列，但缺卸载触发点与缓存复位信号**：属实（出处：`ash_renderer/src/driver/upload/reclaim.rs`、`ash_renderer/crates/ash_scene/src/mechanism/interaction/selection.rs`、`ash_renderer/src/driver/render_loop/scene_stage.rs`）。现役上传与回收链已经能把卸载退场的网格区间、贴图（含取消后台压缩任务）、描述符槽、对象槽和光追加速结构（BLAS）经延迟回收队列安全排空；只需要在卸载当前场景时给场景根实体一个明确身份、递归销毁旧子树、清空选中态与待处理点选、清空流式进度与包围盒缓存，并通知自动曝光、全局光照体积（SCGI）和阴影缓存按新场景重新落位即可。
5. **外置 `agy-scenes` 插件已完成面板与档案解析，目前切场仍按旧接口名探测并回退重启**：属实（出处：同级插件仓库 `agy-scenes/server/scenes-engine.mjs` 与 `agy-scenes/server/renderer-bridge.mjs`）。插件已经能读 `.agents/docs/场景管理/`、实时体检 `assets/` 下模型文件与 `.git/info/exclude`、带 `--scene <路径>` 启动渲染器、读取 `streaming_stats` 识别当前场景路径，并通过 `set_camera` / `sun_set` / `exposure_set` 套用书签与光照；目前它在运行期切场时探测的是此前误设想的 `ash_renderer/switch_scene`，探测不到便自动回退为“关掉旧进程再重开”。在 `16.2` 补齐纯底层 `ash_renderer/unload_world` 后，`16.3` 将插件改为直接编排 `unload_world` → `load_world` → 设机位与光照即可实现零重启无缝切换。

---

## 二、统一测试场景分类文件夹规范（定案）

所有自研渲染器使用的外部测试场景模型一律收拢进仓库根 **`assets/scenes/`** 下，与 Bevy 上游自带资产彻底隔离；`.git/info/exclude` 只需维护一条 **`assets/scenes/`** 规则即可管住全部分类场景，杜绝遗漏提交大文件。原始未转换的外部压缩包与 FBX 源包继续留在已被 `.gitignore` 忽略的 `assets/external/` 中。

子目录严格对齐 `.agents/docs/场景管理/README.md` 与 `agy-scenes` 插件的 **五大分类**：

| 分类目录（相对 `assets/`） | 对应 `agy-scenes` 分类 | 现役与后续预留场景目标路径（相对 `assets/`） | 落盘时机 |
|---|---|---|---|
| `scenes/indoor/` | `indoor`（室内与半室外） | `scenes/indoor/sponza/glTF/Sponza.gltf`<br>`scenes/indoor/zero_day/zero_day_measure_one.glb` | **步骤 `16.1` 立即归位** |
| `scenes/outdoor/` | `outdoor`（城市与户外大场景） | `scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf`（现役）<br>`scenes/outdoor/emerald_square_dusk/EmeraldSquare_Dusk.gltf`（预留，本机已有源包）<br>`scenes/outdoor/bistro/Exterior/BistroExterior.gltf`（预留） | Day 在 **`16.1` 立即归位**；Dusk / Bistro 按需转正 |
| `scenes/nature/` | `nature`（自然环境与氛围） | `scenes/nature/s18_lab_forest_shelter/scene.gltf`<br>`scenes/nature/s18_lab_sky_horizon/scene.gltf`<br>`scenes/nature/s18_nature_valley/scene.gltf` | 步骤 18 开工前选型落盘 |
| `scenes/material/` | `material`（材质与标定小场） | `scenes/material/polyhaven/<单品名>/...`<br>`scenes/material/s19_surface_lab/scene.gltf`（含树叶/皮肤/绒毛/头发小展台） | 步骤 19 开工前选型落盘（Poly Haven 按需） |
| `scenes/water/` | `water`（水体测试场） | `scenes/water/s20_lake_lab/scene.gltf`、`scenes/water/s20_lake_basin/scene.gltf`<br>`scenes/water/s20_river_lab/scene.gltf`、`scenes/water/s20_river_canyon/scene.gltf`<br>`scenes/water/s20_ocean_lab/scene.gltf`、`scenes/water/s20_ocean_open/scene.gltf` | 步骤 20 开工前选型落盘 |

> 说明：单个场景目录名统一采用小写字母、数字与下划线（如 `emerald_square_day`、`s18_nature_valley`），避免空格和中文路径给命令行脚本与资产加载器带来兼容隐患；每个场景在 `.agents/docs/场景管理/NN-<scene-id>/README.md` 中登记的 `asset_path` 填写相对 `assets/` 的上述路径（例如 `scenes/indoor/sponza/glTF/Sponza.gltf`），`exclude_pattern` 统一填写 `assets/scenes/`。

---

## 三、分段拆解与验收标准

严格按“**先定目录规范并归位现役三场景 → 再补渲染器纯底层远程卸载原语 → 最后适配 Agy 插件远程编排并全链路终验**”的依赖顺序拆为 3 段，每段可独立从 `step/16` 拉出中步骤分支（`step/16.1`～`step/16.3`）独立验收收官。

### 16.1 测试场景分类目录规范与现役三场景归位

- **一句话目标**：按 `assets/scenes/<分类>/<场景名>/` 统一敲定全部现役与未来测试场景的落位路径，将本机现役三大场景模型整齐归位并同步默认路径常量、测试脚本与档案文档，为 `16.2` 远程卸载联调与步骤 18～20 扩充场景打好干净统一的文件路径底座；本段不改渲染器加载卸载功能逻辑，也不提前拉取步骤 18～20 的新模型。
- **打算做成什么**：
  1. **本机现役三场景文件归位与 Git 排除收口**：将本机已有的 `assets/sponza/`、`assets/zero_day/`、`assets/emerald/emerald_square_day/` 分别迁入 `assets/scenes/indoor/sponza/`、`assets/scenes/indoor/zero_day/`、`assets/scenes/outdoor/emerald_square_day/`（清理搬空后的旧空目录）；把 `.git/info/exclude` 中零散的三行旧路径收拢为统一的 `assets/scenes/` 一条规则，确保全部五类外部测试资产天然隔绝在 Git 之外。
  2. **同步渲染器默认路径与仓库脚本**：仅更新渲染器内默认场景路径常量（`world_asset.rs` 的 `SPONZA` 与 `gltf_stream_manager.rs` 的流式单测路径）以及仓内引用旧路径的回归脚本与帮助示例（`tools/gi_acceptance.py`、`tools/gi_limits.py`、`tools/gi_stress.py`、`tools/shadow_test.py`、`tools/scene_sponza.py`、`tools/scene_zero_day.py`、`tools/brp.py`、`ash_renderer/README.md`），顺带核对 `tools/fetch_polyhaven.py` 默认输出目录是否对齐 `assets/scenes/material/polyhaven/`（施工时核实代码钉明）。
  3. **同步场景档案与全仓路径指引**：更新 `.agents/docs/场景管理/` 下 `01-sponza`、`02-zero-day`、`03-emerald-square-day` 三个现役档案的 `asset_path`、`asset_dir`、`exclude_pattern`、获取与启动命令，同步总目录预留规划表、`测试场景资产获取与处理.md` 跨机复现手册以及步骤 18～20 测试场景目录中引用的路径示例，使全部文档、磁盘路径和脚本口径 100% 一致。
- **验收标准（判定线草案）**：
  - `git status` 中零外部模型/贴图文件暴露，`.git/info/exclude` 已统一收口为 `assets/scenes/`；
  - `cargo test` 全仓单测（含 Sponza 流式加载单测与 11 项架构守卫）全绿、0 告警；
  - 实机用默认无参启动（Sponza）、`--scene scenes/indoor/zero_day/zero_day_measure_one.glb`、`--scene scenes/outdoor/emerald_square_day/EmeraldSquare_Day.gltf` 均正常进场且验证层 0 报错；
  - 打开 `agy-scenes` 面板确认 3 个现役场景全部识别为「已就绪」且排除状态、文件数与字节数正常显示。
- **明确不碰什么**：不往渲染器内加任何场景清单解析、短名查表或预设读取代码；不新增 BRP 接口；不改 Egui 面板；不提前下载步骤 18～20 的新场景模型。

### 16.2 渲染器纯路径 Remote 卸载接口与显存回收闭环

- **一句话目标**：给 `ash_renderer` 补齐唯一的纯底层远程卸载能力 `ash_renderer/unload_world`，把在飞流式任务取消、旧场景实体清理、显存/光追延迟回收与曝光/GI/阴影缓存复位做成安全闭环，与既有 `ash_renderer/load_world` 配合支撑 `16.3` 中 `agy-scenes` 的零重启远程切场；本段绝不把场景清单、场景 ID、机位书签或界面做进渲染器。
- **打算做成什么**：
  1. **流式任务代次隔离与取消**：给流式进场管理器和后台网格/贴图优先级工作池加上单调递增的“加载代次号”以及一键清空排队任务的能力；卸载时立即推进代次、清空尚未出队的旧任务与待合流句柄表，拦截并丢弃后台线程正在收尾的旧代次产物，杜绝旧场景的网格或贴图在卸载后甚至切入新场景后串进世界。
  2. **受管场景根标记与干净卸载回收**：给启动进场和 `load_world` 创建的场景根实体打上统一标记（与宿主主相机、主方向光、引擎全局系统严格隔离，绝不误删主相机和主方向光）；卸载时递归销毁全部受管场景根实体、清空当前物体选中态与待处理点选请求、复位流式加载进度（`scene_path` 置空、`active` 置 `false`），驱动既有实例账本与延迟回收队列把旧网格区间、旧贴图（含取消后台 BCn 压缩）、旧描述符槽、旧对象槽和旧 BLAS/TLAS 全部安全归还显存池。
  3. **渲染侧状态复位与 BRP `ash_renderer/unload_world` 注册**：卸载后清空场景包围盒缓存，向驱动层发出一次性场景重置信号，让自动曝光恢复中性初值、SCGI 表面缓存与体积范围在新场景进场时重新按新包围盒落位、阴影缓存清空旧帧残影，防止上一场景的亮度惯性或间接光色偏串味到新场景；在远程插件注册唯一的 `ash_renderer/unload_world` 方法（返回卸掉的根实体数、取消的在飞任务数与新代次号），同步将远程方法总数守卫单测从 106 项更新为 107 项，既有 106 个接口（含 `load_world` 单独调用时的叠加语义）保持 100% 兼容。
- **验收标准（判定线草案）**：
  - 单元测试覆盖：旧代次流式结果自动丢弃、空世界重复调用 `unload_world` 幂等成功不报错、卸载只销毁受管场景根且主相机/主方向光完好保留、107 个自定义远程方法全注册、11 项跨包架构守卫全绿；
  - 实机通过 BRP 连续执行 `Sponza → unload_world → load_world(zero_day) → unload_world → load_world(emerald_square_day) → unload_world → load_world(Sponza)`，并在流式加载未完成中途执行 `unload_world` 打断切场：确认每次卸载后旧实体归零、新场景无残影与旧光影串色、最后切回 Sponza 显存稳态回落至初始基线无单调泄漏、Debug Vulkan Validation + SyncVal 全程 0 VUID / 0 SYNC。
- **明确不碰什么**：不新增 `scene_list`、`scene_status`、`switch_scene`、`apply_scene_preset` 接口；不读取 `.agents/docs/场景管理/`；不做 Egui 场景页面；不改变原有 `ash_renderer/load_world` 单独调用时的叠加行为；不改 Bevy 上游源码。

### 16.3 Agy 插件 Remote 编排适配与全链路联调终验

- **一句话目标**：把外置 `agy-scenes` 插件的「切换场景」逻辑改接为经 Remote 编排 `ash_renderer/unload_world` → `ash_renderer/load_world` → 设相机/太阳/曝光预设，并跑通三大现役场景在插件面板中的启动、零重启切场、机位书签与全仓回归终验，完成步骤 16 收官。
- **打算做成什么**：
  1. **外置 `agy-scenes` 插件 Remote 切场编排适配**（外置插件仓库 `agy-scenes`）：把运行中渲染器的能力探测从旧设想的 `ash_renderer/switch_scene` 改为探测 `ash_renderer/unload_world` + `ash_renderer/load_world`；用户点击「切换到此场景」时，由插件依次调用 `unload_world` 卸掉旧场 → 调用 `load_world { path, mode }` 载入目标模型路径 → 等待新骨架就绪 → 按场景档案依次调用 `set_camera`、`sun_set`、`exposure_set` 摆好视角与光照；对尚未包含 `unload_world` 的旧版二进制继续保留托管平滑重启回退，并跑通插件自身的类型检查、前端打包与服务冒烟测试。
  2. **端到端实机联调**：实机验证 `agy-scenes` 面板对三个已归位现役场景的完整控制链路——① 卡片磁盘就绪与体积显示准确；② 一键以此场景启动渲染器（兼容 `publish` / `Release` / `Debug`）并自动套用默认机位与太阳曝光；③ 运行中连续点击切换三个场景全部命中「零重启远程编排切场」且画面、当前活跃场景高亮、机位书签与光照预设均准确同步。
  3. **步骤 16 全量回归与收官**：完成全仓单测、11 项跨包架构守卫、0 告警、107 个 BRP 接口、三大场景 Debug 0 VUID 与 `/publish` Release 独立版冒烟核销，并如实回填步骤 16 及各段 README 的实测结果。
- **明确不碰什么**：不把任何场景清单、书签管理或界面搬回渲染器；不另造重型离线自动下载器（沿用既有跨机复现手册与仓内转换脚本，后续需要再单独立项）；不改渲染画质算法（留步骤 17）；不把外部大资产提交进 Git。

---

## 四、风险提醒与跨包防线

1. **跨仓库协作边界**：`16.1` 与 `16.2` 的改动全部在本仓库（`bevy` / `ash_renderer`）；`16.3.1` 涉及外置同级插件仓库 `D:\Workspace\GithubSelf\agy-scenes`，施工与提交时须严格分开仓库管理，互不污染。
2. **加载中途卸载竞态**：流式加载 500 MB `zero_day` 或 835 MB `Emerald Square` 期间，后台线程池同时在解码网格、解码 PNG 和压缩 BCn；`16.2` 必须用代次号同时拦截流式工作池回包，并借助 `reclaim_retired` 中既有的 `bcn_workers.cancel(id)` 取消滞留压缩任务，避免新旧资产串台。
3. **跨包架构红线**：`ash_scene` 继续保持零 `ash`/Vulkan 依赖，卸载对渲染侧缓存的复位通过 `ash_render_core` / 驱动桥接信号传递；全仓保持 11 项跨包架构守卫全绿与单文件 ≤ 700 行红线。
