# BRP 直控使用指南：逐命令用法、与 MCP 的分界及 Skill + CLI 定位

这篇文档是步骤 3.12 交付的命令行直控工具（`tools/brp.py`）的上手指南与架构定位说明，重点回答三个问题：怎么用命令行直接操控运行中的渲染器？BRP 和 MCP（Model Context Protocol）到底有什么区别？为什么我们刻意做成了“文档 + CLI”的轻量化分层？协议底层细节请看[bevy_remote BRP 协议](../../../docs/笔记/宿主与场景/bevy_remote%20BRP协议.md)，3.12 施工与验收过程请看[3.12 施工记录](3.12-CLI直控施工记录：BRP方法族、相机CLI输入源与连接闭环.md)。

> 现状提示：本篇以步骤 3.12 / 3.13 奠定的 11 条核心命令为教学起点。后续随着渲染管线不断扩展，宿主注册的自定义 BRP 方法已扩充至 **93 个**，最新完整方法分组与现行代码结构请查阅[bevy_remote BRP 协议](../../../docs/笔记/宿主与场景/bevy_remote%20BRP协议.md)第 6 节，命令行最新可用子命令以 `python tools/brp.py --help` 和 `discover` 输出为准。

**`ash_renderer` 通过内置的 BRP（Bevy Remote Protocol，基于本机 HTTP 的 JSON-RPC 2.0 远程协议）在 `127.0.0.1:15702` 暴露了整个 Bevy World；`tools/brp.py` 把底层协议封装成一条条直白的子命令，让开发者或 AI 不用打开界面、不用抢占鼠标，就能完成“查层级树 → 改物体变换 → 调相机视角”的闭环，每次写入都带写后读回校验和原始错误码。**

## 1. 怎么用：启动宿主与逐命令示例

### 1.1 启动宿主（BRP 随程序自动开启）

```bash
cargo run -p ash_renderer          # 或直接运行 target/debug/ash_renderer.exe
```

使用前记住三条运行行为：

- **默认监听 `127.0.0.1:15702`**：BRP 服务在宿主 `Startup` 阶段自动启动，无需加任何命令行开关（`15702` 是 `bevy_remote` 的默认端口；后续正式发布到 `publish/` 的版本会自动错开到 `15710`）。因为本宿主禁用了 `bevy_render`、没有 `RenderApp`，所以不会启动 `15703` 端口。
- **后台启动时窗口默认处于最小化状态**：如果你在终端后台启动 exe、且打算随后抓图取证，记得先用 `PostMessage WM_SYSCOMMAND SC_RESTORE` 把窗口还原，再运行 `tools/capture_window.py`。
- **安全边界**：BRP 默认只绑定本机回环地址 `127.0.0.1` 且**完全没有身份鉴权**，仅限本机开发调试使用，绝不要改成对外监听。

### 1.2 核心子命令用法

全局参数 `--host` 和 `--port` 必须放在**子命令前面**。下面 11 条是步骤 3.12 / 3.13 确立的核心命令（完整最新子命令列表请直接运行 `python tools/brp.py --help` 查看）：

```bash
# ① 场景层级树：只列相关实体并按父子树形缩进，格式与 egui 层级树窗口一致
python tools/brp.py tree
#   brp: 相关 16 / 全部 434
#   WorldAssetRoot #398  [398v0]
#     Scene0 #419 ...
#       Hose_low.HoseMat #426  [mesh]  [mat]  [426v0]   ← 末尾的实体号可直接传给写命令

# ② 查看单个实体详情（调用官方 world.inspect）：列出所有组件的反射值与序列化值
python tools/brp.py inspect --entity 426v0

# ③ 查询实体列表（调用官方 world.query）：支持组件短名，自动补全为完整类型路径
python tools/brp.py query --data Transform --with Mesh3d     # 读取 Transform，要求实体带 Mesh3d
python tools/brp.py query --option all --with Mesh3d         # 一次抓取该实体的全部可读组件

# ④ 修改物体 Transform（位移/旋转/缩放均可按需选填；欧拉角采用 YXZ 顺序度数，成功会返回写后读回值）
python tools/brp.py set-transform 426v0 --translation 0 0.5 0
python tools/brp.py set-transform 426v0 --rotation-deg 0 15 0 --scale 1 1.5 1

# ⑤ 控制轨道相机（各项可选；zoom 与滚轮语义一致，< 1 为推近；俯仰限位 ±89°，距离 0.5~10）
python tools/brp.py camera --yaw-deg 75 --zoom 0.7
python tools/brp.py camera --target 0 0.3 0 --pitch-deg 18 --radius 1.28

# ⑥ 虚拟鼠标移动（步骤 3.13 新增）：使用逻辑像素 points 单位，左上角为原点（与 egui 同坐标系）
python tools/brp.py mouse-move --x 952.8 --y 369.6

# ⑦ 虚拟鼠标按下/抬起：按下前先用 ⑥ 把指针移到目标点
python tools/brp.py mouse-button --button left --action press
python tools/brp.py mouse-button --button left --action release
python tools/brp.py mouse-button --action release --all      # 兜底释放全部按住的按键，防止卡死在按住态

# ⑧ 虚拟滚轮（--lines 和 --pixels 二选一；正值向上滚动 = 相机推近）
python tools/brp.py mouse-wheel --lines 3

# ⑨ 读取当前虚拟鼠标状态：坐标、按住的按键、窗口逻辑尺寸、缩放系数和本帧累计滚轮
python tools/brp.py mouse-status

# ⑩ 列出宿主全部可用 BRP 方法名与参数说明（现场速查协议，不用翻文档）
python tools/brp.py discover

# ⑪ 原始 JSON-RPC 透传兜底：调用任意 Bevy 官方内置或自定义方法
python tools/brp.py raw --method world.summarize
python tools/brp.py raw --method world.list_components
```

日常使用记住四条约定：

- **实体编号与生效时机**：实体号采用 `索引v代数` 格式（例如 `426v0`，直接从 `tree` 的输出末尾复制即可）。所有写请求在帧尾的 `RemoteLast` 阶段统一执行，**下一帧画面生效**（稳态下延迟约 1 帧，即 16 ms）。查询时的短名解析会先向宿主拉取全量组件列表，再按最后一个 `::` 之后的名称唯一匹配；如果输入里已经包含 `::` 则按全路径原样透传。
- **虚拟鼠标不碰操作系统光标**：步骤 3.13 的虚拟鼠标命令直接往 Bevy 应用层的 `Messages<WindowEvent>` 缓冲里写事件（和 `bevy_winit` 处于同一层），完全不抢占真实鼠标光标、窗口焦点和剪贴板，因此不受“仅限无人模式注入真实鼠标”的安全纪律限制。需要拖拽时按 `move → press → 逐点 move → release` 顺序发即可（相邻命令间隔至少 1 帧更贴近真实操作）；相机拖拽换算比例为每拖动一个窗口高度旋转 `360°`（720 pt 窗口高时约 `0.5°/pt`），滚轮每格按 `× 0.95` 缩放距离。
- **退出码含义**：`0` 表示成功；`1` 表示 BRP 协议层返回了错误（响应 JSON 里的 `error.code` 会保留原码，如 `-23401 ENTITY_NOT_FOUND`、`-32602 INVALID_PARAMS`，宿主本身不受影响继续运行）；`2` 表示连不上宿主或命令行参数用法有误。
- **配套截图取证**：改动前后各运行一次 `python tools/capture_window.py --pid <pid> --out .temp/xx.png`（按窗口句柄抓图，不遮挡桌面），再用视觉能力对照前后画面，即可完成自动化画面验收。

### 1.3 如何在宿主侧新增自定义 BRP 方法

所有自定义方法都在 `ash_renderer/src/remote/mod.rs` 的 `AshRemotePlugin::build` 里通过 `with_method_main` 统一注册（具体实现按领域拆在 `src/remote/` 下的 `edit/`、`features/`、`census/`、`common/` 四个子模块中）。

每个方法处理函数本质上就是一个普通的 Bevy system（输入 `In<Option<Value>>`，输出 `BrpResult`）。写操作惯例是独占 `&mut World` 直接调用场景机制层已有的共享函数（例如 `apply_transform_edit`、`apply_camera_command`），**和 egui 面板共用同一套逻辑**，不维护两套代码。注册完重新编译启动后，`python tools/brp.py discover` 会自动发现新方法，客户端无需硬编码同步。

## 2. BRP 和 MCP 到底有什么区别

BRP 和 MCP（Model Context Protocol）底层都用 JSON-RPC 2.0，也都有“发现可用方法 + 发起调用”的形态，所以很容易被混为一谈。其实两者的定位非常清晰，差别在于**服务端是谁、面向谁、解决什么问题**：

| 对比维度 | BRP（`bevy_remote`） | MCP（Model Context Protocol） |
|---|---|---|
| 服务端在哪 | **直接嵌在游戏引擎进程内部**（插件自起 HTTP 服务），Bevy World 就是后端 | **独立运行的工具进程**，由工具作者单独编写部署 |
| 谁来调用 | 任何能发 HTTP 请求的程序（`curl`、Python、浏览器、脚本），零协议门槛 | 必须由支持 MCP 协议的 AI 宿主（IDE / 桌面端等）接入 |
| 暴露的内容 | 引擎 World 里的实体、组件、资源增删改查以及自定义 system，**语义紧贴 ECS** | 任意函数工具、资源、提示模板，**语义由工具方自定义** |
| 发现与治理 | `rpc.discover` 返回方法名与参数结构 | `tools/list` 等原语，配套权限审批与会话管理 |
| 传输通道 | HTTP（本机 `127.0.0.1:15702`） | stdio / Streamable HTTP 等 |
| 核心解决的问题 | **“如何从外部读写一个正在运行的引擎实例”** | **“AI 宿主如何统一发现并安全调用外部工具”** |

落到本项目的判断很简单：

1. **步骤 3.12 选 BRP，是因为服务端几乎零成本**：宿主加两行插件代码，就立刻拿到现成的 ECS 服务端、全套内置检视方法和反射序列化；如果直接做 MCP，就得自己写独立进程再手包一层 ECS 通信。
2. **两者不是竞争关系，而是上下叠层关系**：如果以后确实需要让其他 MCP 客户端连进来，完全可以写一个极薄的 MCP 适配层，把 `tree`、`set-transform`、`camera` 等工具请求转发给 `127.0.0.1:15702` 的 BRP。现阶段没有这个跨客户端需求，没必要多养一层常驻进程。

记住一句话就行：**BRP 把引擎变成一个可直接操控的 ECS 服务端，MCP 把工具包装成 AI 宿主可统一发现的服务。**

## 3. 为什么刻意做成“文档 + CLI”的轻量化结构

按照本仓库的能力分层习惯（操作流程靠 Skill 或文档说明、具体执行靠脚本、底层通信靠稳定协议），步骤 3.12 的交付物正好拆成了三层：

| 层级 | 本项目对应物 | 承担的职责 |
|---|---|---|
| 底层通道（协议） | BRP（宿主内嵌 HTTP 服务） | 机器接口：稳定的 JSON-RPC 方法集合 |
| 执行工具（CLI） | `tools/brp.py` 子命令集合 | 把 JSON-RPC 封成命令行，人和 AI 都不必手拼 JSON |
| 使用知识（文档） | 本指南 + 协议笔记 + 施工记录 + 段 README | 说明什么时候用、怎么组合、有哪些注意事项 |

这就是典型的 **Skill + CLI** 分层思路，和重型 MCP 方案的取舍如下：

- **“文档 + CLI”胜在轻便透明**：没有额外常驻进程、每条命令都可以直接放进管道里组合测试、知识跟着代码仓库走、出了问题直接看终端输出就能定位；唯一的缺点是 AI 需要先读文档才知道有 `tools/brp.py` 这个工具。
- **MCP 胜在自动发现与权限治理**：接上就能自动把工具列表暴露给任何 MCP 客户端，适合面向广泛外部用户的通用工具；代价是多维护一层协议与常驻进程。

因为目前消费者非常明确（只有本仓库内的开发者和 AI 会话），文档加 CLI 已经足够顺手。暂时没有单独注册成独立 Skill，是因为用法一页指南就能说透；以后如果跨会话自动触发的需求变复杂，再包一层薄 Skill 入口指向本指南即可，底层三层结构不用动。

## 4. 可直接复制的完整实战脚本

下面是一套从启动宿主、修改场景到虚拟鼠标操作并优雅退出的完整命令序列：

```bash
# 1. 后台启动宿主 → 等待 15702 端口就绪 → 获取进程 PID
./target/debug/ash_renderer.exe > .temp/host.log 2>&1 &
python -c "
import socket, time
for i in range(40):
    s = socket.socket(); s.settimeout(1)
    try:
        s.connect(('127.0.0.1', 15702)); print('BRP up'); break
    except OSError:
        time.sleep(1)
    finally:
        s.close()
"
powershell -NoProfile -Command "(Get-Process ash_renderer).Id"

# 2. 后台启动的窗口默认处于最小化态：先发消息还原再抓图（不碰真实鼠标键盘）
python -c "import ctypes; ctypes.windll.user32.PostMessageW(0x<HWND>, 0x0112, 0xF120, 0)"

# 3. 自动化闭环：基线截图 → 修改物体变换与相机 → 改动后截图对比
python tools/capture_window.py --pid <PID> --out .temp/01-baseline.png
python tools/brp.py set-transform <entity> --translation 0 0.5 0
python tools/brp.py camera --yaw-deg 75 --zoom 0.9
python tools/capture_window.py --pid <PID> --out .temp/02-after.png

# 4. 虚拟鼠标拖拽旋转视角（不抢占真实鼠标，也可用来点选 egui 面板控件）
python tools/brp.py mouse-move --x 952.8 --y 369.6
python tools/brp.py mouse-button --button left --action press
python tools/brp.py mouse-move --x 792.8 --y 279.6
python tools/brp.py mouse-button --button left --action release
python tools/brp.py mouse-status

# 5. 发送关闭消息，让宿主走正常的资源销毁流程优雅退出
python -c "import ctypes; ctypes.windll.user32.PostMessageW(0x<HWND>, 0x0010, 0, 0)"
```

操作时留意三点：宿主必须先跑起来（连不上返回退出码 `2`）；写入命令会在下一帧自动生效，紧跟着抓图就能看到新画面；如果需要指定非默认端口，`--host` 和 `--port` 一定要写在子命令**前面**。
