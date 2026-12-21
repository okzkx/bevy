---
schema: agy-steps/v1
kind: step
id: 1
title: 熟悉 Bevy 结构
milestone: M1 前置
status: completed
status_label: 已收官
summary: 摸清 Bevy 宿主框架、调度循环、插件禁用清单、数据/事件层与 glTF 加载链路
docs:
  designs:
    - title: Bevy 结构笔记（主产出）
      path: Bevy结构笔记.md
    - title: DefaultPlugins分类
      path: 材料/DefaultPlugins分类.md
    - title: Plugin与PluginGroup机制
      path: 材料/Plugin与PluginGroup机制.md
    - title: SubApp机制与取舍
      path: 材料/SubApp机制与取舍.md
    - title: System与调度DSL
      path: 材料/System与调度DSL.md
    - title: System参数与数据访问
      path: 材料/System参数与数据访问.md
    - title: glTF加载链路：从磁盘到Mesh3d
      path: 材料/glTF加载链路：从磁盘到Mesh3d.md
    - title: 事件系统全景：Message队列与Observer回调
      path: 材料/事件系统全景：Message队列与Observer回调.md
    - title: 关系与层级：ChildOf、Children与变换传播
      path: 材料/关系与层级：ChildOf、Children与变换传播.md
    - title: 实体写路径：Bundle、Commands与Query改值
      path: 材料/实体写路径：Bundle、Commands与Query改值.md
    - title: 数据层全景：World、Entity、Resource与Asset
      path: 材料/数据层全景：World、Entity、Resource与Asset.md
  research:
    - title: Bevy 编辑器路线与代码热重载
      path: 材料/Bevy编辑器路线与代码热重载.md
    - title: BSN 场景语法与 Unity 场景对比
      path: 材料/BSN场景语法与Unity场景对比.md
segments:
  - id: "1.1"
    title: 应用骨架与帧循环
    status: completed
    status_label: 收官
    summary: 梳理应用启动、插件组装、子应用与每帧推进顺序
    result_summary: 完整回答帧循环与调度顺序问题，产出主笔记、时序图与 Unity 对照
  - id: "1.2"
    title: 默认插件分类
    status: completed
    status_label: 收官
    summary: 将默认插件分为宿主、渲染与无关三类，拉出禁用名单
    result_summary: 明确禁用 8 个渲染插件的方案，确认数据层与渲染层解耦
  - id: "1.3"
    title: 数据层与读写路径
    status: completed
    status_label: 收官
    summary: 弄清世界、实体、资源、资产以及系统参数和写入方式
    result_summary: 整理出数据层全景、参数访问规则与实体写入选型
  - id: "1.4"
    title: 调度、事件与层级
    status: completed
    status_label: 收官
    summary: 梳理系统排序、消息队列、观察者回调与父子变换传播
    result_summary: 全部沉淀为专题笔记，厘清同步点与变换传播机制
  - id: "1.5"
    title: 场景与 glTF 加载
    status: completed
    status_label: 收官
    summary: 了解 Bevy 场景语法以及 glTF 文件变成网格实体的链路
    result_summary: 完成场景语法对照与 glTF 从磁盘到场景的五步链路梳理
  - id: "1.6"
    title: 编辑器与热重载
    status: completed
    status_label: 收官
    summary: 了解 Bevy 编辑器演进方向及 Rust 热重载边界
    result_summary: 厘清远程协议基建与热重载限制，确定不押注代码热重载
  - id: "1.7"
    title: 状态机与固定步长
    status: skipped
    status_label: 延后
    summary: 了解游戏状态切换与固定时间步调度
    result_summary: 大世界阶段再按需补学，按计划延后
---

# 步骤 1：熟悉 Bevy 的结构

> 状态：**✅ 已收官** ｜ 对应[执行路线图](../学习目标实现步骤.md)

用大白话说，这一步就是动手写渲染器前先摸清 Bevy 引擎的骨架：哪些模块留着给项目当宿主，哪些自带渲染模块要关掉，数据怎么存、系统按什么顺序跑、模型文件又怎么变成场景里的实体。这一步只求搞懂够开工的程度，不求把整个引擎源码从头读完。本步骤属于早期记录，现行源码目录结构请看[代码阅读路线](../../docs/阅读路线/路线.md)。

## 计划

### 为什么要做这一步

这个项目打算借用 Bevy 来管窗口、输入、资产和场景实体，但渲染器本身要用 Vulkan 从零手写。开工搭架子之前，必须先把“哪些拿来用、哪些要绕开”的边界划清楚，避免后面写渲染代码时和引擎自带的渲染栈冲突。

### 总体打算怎么干

1. 跑通官方最基础的几个小例子，直观看清 Bevy 程序从启动到每帧循环是怎么转起来的。
2. 梳理应用、插件、调度器、世界、实体、资源和资产这几个核心概念，并与 Unity 的常见写法建立对照。
3. 把默认插件全家桶逐个分类，拉出禁用清单：哪些属于宿主必需、哪些属于自带渲染必须关闭、哪些暂时无关。
4. 搞懂系统读写路径、事件传播、父子层级，以及 glTF 三维模型从磁盘加载到场景实体的完整过程。

### 明确不碰什么

- 不以读完所有 Bevy 源码为目标，够用来搭宿主壳和取场景数据就停。
- 这一步不写自研渲染代码，实际禁插件后的启动实测留到步骤 2 验证。
- 大世界阶段才用得上的游戏状态机与固定时间步循环先不深挖，明确往后排。

## 结果

开工前定下的四个核心问题全部答完并落成文档，顺利为步骤 2 搭宿主壳铺平道路：

- **理清了主框架与运行顺序**：搞清楚了应用启动、子应用分工、每帧调度推进顺序，以及系统参数和延迟命令的生效时机，并整理成带时序图与 Unity 对照的主笔记。
- **确定了禁渲染插件清单**：把默认插件分成宿主、渲染和无关三类，确认 Bevy 的数据层和渲染层已经解耦，关掉自带渲染族的 8 个插件即可保留窗口、资产和场景能力。
- **补齐了核心机制专题**：覆盖了数据存储、实体写入、消息队列与观察者事件、父子层级与变换传播、新场景语法以及 glTF 模型加载五步链路，同时摸清了官方编辑器路线与 Rust 热重载的现实局限。
- **唯一留开项**：游戏状态机与固定步长循环要到大世界阶段（如加载屏或分帧调度）才用得上，明确延后，不算欠账。

## 施工顺序

| 编号 | 主题 | 计划做什么 | 实际结果 | 状态 |
|---|---|---|---|---|
| 1.1 | 应用骨架与帧循环 | 梳理应用启动、插件组装、子应用与每帧推进顺序 | 完整回答帧循环与调度顺序问题，产出主笔记、时序图与 Unity 对照 | ✅ 收官 |
| 1.2 | 默认插件分类 | 将默认插件分为宿主、渲染与无关三类，拉出禁用名单 | 明确禁用 8 个渲染插件的方案，确认数据层与渲染层解耦 | ✅ 收官 |
| 1.3 | 数据层与读写路径 | 弄清世界、实体、资源、资产以及系统参数和写入方式 | 整理出数据层全景、参数访问规则与实体写入选型 | ✅ 收官 |
| 1.4 | 调度、事件与层级 | 梳理系统排序、消息队列、观察者回调与父子变换传播 | 全部沉淀为专题笔记，厘清同步点与变换传播机制 | ✅ 收官 |
| 1.5 | 场景与 glTF 加载 | 了解 Bevy 场景语法以及 glTF 文件变成网格实体的链路 | 完成场景语法对照与 glTF 从磁盘到场景的五步链路梳理 | ✅ 收官 |
| 1.6 | 编辑器与热重载 | 了解 Bevy 编辑器演进方向及 Rust 热重载边界 | 厘清远程协议基建与热重载限制，确定不押注代码热重载 | ✅ 收官 |
| 1.7 | 状态机与固定步长 | 了解游戏状态切换与固定时间步调度 | 大世界阶段再按需补学，按计划延后 | ⬜ 延后 |

## 详细材料

- **主产出**：[Bevy 结构笔记](Bevy结构笔记.md)
- **骨架与插件**：[SubApp 机制与取舍](材料/SubApp机制与取舍.md) ｜ [Plugin 与 PluginGroup 机制](材料/Plugin与PluginGroup机制.md) ｜ [DefaultPlugins 分类](材料/DefaultPlugins分类.md)
- **数据与系统**：[数据层全景：World、Entity、Resource 与 Asset](材料/数据层全景：World、Entity、Resource与Asset.md) ｜ [System 与调度 DSL](材料/System与调度DSL.md) ｜ [System 参数与数据访问](材料/System参数与数据访问.md) ｜ [实体写路径：Bundle、Commands 与 Query 改值](材料/实体写路径：Bundle、Commands与Query改值.md)
- **事件、层级与场景**：[事件系统全景：Message 队列与 Observer 回调](材料/事件系统全景：Message队列与Observer回调.md) ｜ [关系与层级：ChildOf、Children 与变换传播](材料/关系与层级：ChildOf、Children与变换传播.md) ｜ [BSN 场景语法与 Unity 场景对比](材料/BSN场景语法与Unity场景对比.md) ｜ [glTF 加载链路：从磁盘到 Mesh3d](材料/glTF加载链路：从磁盘到Mesh3d.md)
- **生态调研**：[Bevy 编辑器路线与代码热重载](材料/Bevy编辑器路线与代码热重载.md)
- **相关入口**：[学习目标实现步骤](../学习目标实现步骤.md) ｜ [代码阅读路线](../../docs/阅读路线/路线.md) ｜ [步骤 README 规范](../../rules/步骤README规范.md)
