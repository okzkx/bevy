---
schema: agy-steps/v1
kind: step
id: 2
title: 宿主壳
milestone: M1
status: completed
status_label: 已收官
summary: 禁用官方渲染栈，打通 Bevy + Win32 原生窗口 + 自建 ash Vulkan 双帧清屏循环
docs:
  designs:
    - title: 步骤 2 宿主壳搭建记录
      path: 2-宿主壳搭建记录.md
    - title: 帧流程：一帧之内各 Vulkan 对象如何接力
      path: 材料/帧流程：一帧之内各Vulkan对象如何接力.md
    - title: 错误处理体系：两 Tier 思想与优雅退出
      path: ../../docs/错误处理/错误处理体系：两Tier思想与优雅退出.md
    - title: Context与Swapchain分家：按生命周期拆分
      path: 材料/Context与Swapchain分家：按生命周期拆分.md
    - title: PipelineStage：屏障与信号量的共同语言
      path: 材料/PipelineStage：屏障与信号量的共同语言.md
    - title: VulkanContext字段释义：从Entry到Swapchain
      path: 材料/VulkanContext字段释义：从Entry到Swapchain.md
    - title: 三者关系：Context、Swapchain与FramePool
      path: 材料/三者关系：Context、Swapchain与FramePool.md
    - title: 窗口闸门：最小化死锁与resize卡顿的实测与修复
      path: 材料/窗口闸门：最小化死锁与resize卡顿的实测与修复.md
  research:
    - title: 窗口链路侦察：WinitPlugin、RawHandleWrapper与事件进ECS
      path: 材料/窗口链路侦察：WinitPlugin、RawHandleWrapper与事件进ECS.md
  reports:
    - title: 已实现缺陷与修复验收（3.2 前置闭环）
      path: ../3-静态取数链路/3.2-buffer侧上传/已实现缺陷与修复验收.md
segments:
  - id: "2.1"
    title: 确定工程位置
    status: completed
    status_label: 收官
    summary: 定下自研渲染器在仓库中的落点与依赖方式
    result_summary: 定为仓库根目录独立成员工程，直接复用本仓 Bevy 依赖
  - id: "2.2"
    title: 组装禁渲染壳
    status: completed
    status_label: 收官
    summary: 关闭自带渲染插件并解决连带报错，确认无原后端介入
    result_summary: 禁用 8 个渲染插件与连带物理渲染插件，启动干净且无原后端初始化
  - id: "2.3"
    title: 接通窗口句柄链
    status: completed
    status_label: 收官
    summary: 经原生窗口句柄建通设备、队列与交换链
    result_summary: 手写 Windows 表面对接，实机成功建通设备与交换链
  - id: "2.4"
    title: 跑通清屏帧循环
    status: completed
    status_label: 收官
    summary: 跑通双帧清屏、窗口缩放重建与优雅退出
    result_summary: 清屏、缩放与有序退出跑通，并补修最小化死锁与缩放卡顿；初版同步缺陷已于 3.2 前关闭
---

# 步骤 2：宿主壳（禁渲染 Bevy 与 Vulkan 清屏循环）

> 状态：**✅ 已收官**（历史实跑通过；后续复核查出的帧同步与退出缺陷已于步骤 3.2 关闭）｜ 对应[执行路线图](../学习目标实现步骤.md)

用大白话说，这一步就是给整个自研渲染器立起最底层的空壳子：关掉 Bevy 自带渲染栈，保住它的窗口、输入和资产管理，再把我们自己用 Vulkan 写的清屏循环接上去。这一步只证明“壳子能稳稳转起来”，先不画任何三维模型。本步骤属于早期记录，现行源码目录结构请看[代码阅读路线](../../docs/阅读路线/路线.md)。

## 计划

### 为什么要做这一步

在往显卡搬模型和写着色器之前，必须先验证最核心的前提能不能成立——禁用自带渲染插件的 Bevy 窗口，能不能和我们自建的 Vulkan 渲染循环和平共处，而且全程绝不悄悄启动 Bevy 原本的图形后端。

### 总体打算怎么干

1. 决定自研渲染器在仓库里的工程位置，直接复用本仓库的 Bevy 源码。
2. 组装最小应用，关掉自带渲染插件和连带依赖，验证启动干净且没有多余图形后端。
3. 从 Bevy 主窗口拿到操作系统原生句柄，连通 Vulkan 实例、显卡设备、队列和交换链（轮流画图再交给屏幕显示的那几张画布）。
4. 跑通双帧并发的清屏循环，接好窗口缩放重建和关闭窗口后的反序清理。

### 明确不碰什么

- 不画任何三维几何、贴图或光照，这些全部留给步骤 3。
- 窗口表面对接只走 Windows 原生路径，不额外引入跨平台窗口桥接库。
- 坚持分层错误处理，启动或运行时遇到问题走优雅报错与退出，不随意崩溃。

## 结果

宿主空壳与清屏循环全部落地并实机跑通，随后补修了窗口体验问题，也在步骤 3.2 前彻底关闭了复核发现的同步隐患：

- **禁渲染宿主顺利立稳**：自研渲染器作为仓库根目录的独立成员工程落地；关掉 8 个自带渲染插件及连带的物理渲染插件、手动补齐贴图格式支持后，程序顺利启动，日志无警告，也完全没有初始化引擎原本的图形后端。
- **清屏、缩放与退出全链路跑通**：通过手写 Windows 窗口表面对接，在 RTX 2060 上成功建起交换链并跑通双帧并发清屏；按资源寿命把上下文、交换链和帧池拆开，当场抓出并修掉了缩放重建时“先建新后拆旧”引发的窗口占用报错，关闭窗口也能按反序干净退出。
- **窗口体验与错误处理补齐**：后续排查并修掉了两个明显卡手的问题——窗口最小化后死锁无法还原，以及拖动缩放时卡顿掉帧；同时建立起项目通用的两级错误处理与优雅退出体系，初始化全程零崩溃。
- **复核缺陷与最终闭环（重要说明）**：后续源码复核查出，步骤 2 初版帧循环在栅栏（CPU 用来等 GPU 干完活的完成通知）重置时机、提交信号量复用和退出等待顺序上仍存在同步缺陷。这些隐患没有被旧记录掩盖，而是在步骤 3.2 开工前的专项修复中全部补齐，并在实际开启验证层与同步验证下复测通过，详见[已实现缺陷与修复验收](../3-静态取数链路/3.2-buffer侧上传/已实现缺陷与修复验收.md)。

## 施工顺序

| 编号 | 阶段 | 计划做什么 | 实际结果 | 状态 |
|---|---|---|---|---|
| 2.1 | 确定工程位置 | 定下自研渲染器在仓库中的落点与依赖方式 | 定为仓库根目录独立成员工程，直接复用本仓 Bevy 依赖 | ✅ 收官 |
| 2.2 | 组装禁渲染壳 | 关闭自带渲染插件并解决连带报错，确认无原后端介入 | 禁用 8 个渲染插件与连带物理渲染插件，启动干净且无原后端初始化 | ✅ 收官 |
| 2.3 | 接通窗口句柄链 | 经原生窗口句柄建通设备、队列与交换链 | 手写 Windows 表面对接，实机成功建通设备与交换链 | ✅ 收官 |
| 2.4 | 跑通清屏帧循环 | 跑通双帧清屏、窗口缩放重建与优雅退出 | 清屏、缩放与有序退出跑通，并补修最小化死锁与缩放卡顿；初版同步缺陷已于 3.2 前关闭 | ✅ 收官 |

## 详细材料

- **主产出与缺陷闭环**：[步骤 2 宿主壳搭建记录](2-宿主壳搭建记录.md) ｜ [已实现缺陷与修复验收（步骤 2 同步隐患后续闭环）](../3-静态取数链路/3.2-buffer侧上传/已实现缺陷与修复验收.md)
- **窗口与初始化**：[窗口链路侦察：WinitPlugin、RawHandleWrapper 与事件进 ECS](材料/窗口链路侦察：WinitPlugin、RawHandleWrapper与事件进ECS.md) ｜ [VulkanContext 字段释义：从 Entry 到 Swapchain](材料/VulkanContext字段释义：从Entry到Swapchain.md) ｜ [Context 与 Swapchain 分家：按生命周期拆分](材料/Context与Swapchain分家：按生命周期拆分.md) ｜ [窗口闸门：最小化死锁与 resize 卡顿的实测与修复](材料/窗口闸门：最小化死锁与resize卡顿的实测与修复.md)
- **帧循环与同步原理**：[帧流程：一帧之内各 Vulkan 对象如何接力](材料/帧流程：一帧之内各Vulkan对象如何接力.md) ｜ [三者关系：Context、Swapchain 与 FramePool](材料/三者关系：Context、Swapchain与FramePool.md) ｜ [PipelineStage：屏障与信号量的共同语言](材料/PipelineStage：屏障与信号量的共同语言.md)
- **错误处理与文档方法**：[错误处理体系：两 Tier 思想与优雅退出](../../docs/错误处理/错误处理体系：两Tier思想与优雅退出.md) ｜ [错误处理语法糖：frenderer syntax 与 ash_renderer 移植](../../docs/错误处理/错误处理语法糖：frenderer%20syntax与ash_renderer移植.md) ｜ [写文档纪律](../../docs/笔记/工程方法/写文档纪律.md)
- **相关入口**：[学习目标实现步骤](../学习目标实现步骤.md) ｜ [代码阅读路线](../../docs/阅读路线/路线.md)
